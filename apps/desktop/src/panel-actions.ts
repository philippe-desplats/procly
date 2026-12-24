import type { NeedsYou } from "./daemon";
import { basename, needsYouCount } from "./labels";
import type { NamedAction } from "./PrimaryAction";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { MenuContext } from "./protocol/MenuContext";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import type { Selected } from "./selection";
import { leaseUrl, placeOf } from "./SelectedPanel";
import { runs } from "./state";

/** One entry of the Actions panel. */
export interface PanelAction {
  id: string;
  label: string;
  /** Its key equivalent in the menu bar, as the entry draws it. */
  keys?: string | undefined;
  /** What the entry leaves to say, quietly. */
  sub?: string | undefined;
  /** Whether it takes something away, so that a few typed letters never land on it. */
  destructive?: boolean;
  run: () => void;
}

export interface PanelSection {
  title: string;
  /** What a result of the section says it comes from. */
  from: string;
  actions: PanelAction[];
}

/** The key equivalents of the menu bar, as a keycap draws them. */
export const KEYS = {
  overview: "⌘0",
  doctor: "⇧⌘D",
  "show-output": "⌘J",
  refresh: "⌘R",
  settings: "⌘,",
  stop: "⌘.",
  "open-in-editor": "⌘E",
  "open-in-terminal": "⌘T",
  "copy-path": "⌥⌘C",
  "copy-main-value": "⌘C",
  "find-in-output": "⌘F",
} satisfies Partial<Record<MenuChoice, string>>;

/** What the panel draws its entries from, and what they do. */
export interface PanelInput {
  /** What the menu bar is told it may do, so that the panel offers nothing the menu would refuse. */
  context: MenuContext;
  selected: Selected | null;
  /** What Enter runs on the selection, or on a screen with nothing to pick, as the bottom bar named it. */
  named: NamedAction | null;
  /** The name of a screen with a primary action of its own and no item to pick, the Orphans and Doctor. */
  screen: "Orphans" | "Doctor" | null;
  worktrees: WorktreeStatus[];
  /** What names the directory at a path, as the bottom bar does. */
  nameOf: (path: string) => string;
  /** The lines of Needs you, which a Go to entry counts for its Worktree. */
  needsYou: NeedsYou[];
  drawer: { drawn: boolean; open: boolean };
  /** Carries out a choice of the menu bar as the menu bar does. */
  choose: (choice: MenuChoice) => void;
  /** Copies `text` and says `message`. */
  copy: (text: string, message: string) => void;
  openLocalhost: (url: string) => void;
  /** Shows the Worktree at `path` and runs its Doctor checks. */
  check: (path: string) => void;
  refresh: () => void;
  openSettings: () => void;
  openWorktreeScreen: (path: string) => void;
  /** How many Jobs run outside any Repository, and what shows them. */
  outsideJobs: number;
  openOutside: () => void;
}

/** The name of the selection, as its tile says it. */
function itemName(selected: Selected): string {
  switch (selected.kind) {
    case "service":
      return selected.service.service;
    case "compose":
      return selected.container.service;
    case "foreign":
      return selected.process.kind === "process" ? selected.process.command : selected.process.name;
    case "job":
      return selected.job.command;
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

function itemActions(input: PanelInput, selected: Selected): PanelAction[] {
  const { context, named, choose, copy } = input;
  const listed: PanelAction[] = [];
  if (context.restart) {
    listed.push({ id: "restart", label: "Restart", run: () => choose("restart") });
  }
  if (context.stop) {
    listed.push({ id: "stop", label: "Stop", keys: KEYS.stop, run: () => choose("stop") });
  }
  const { port, stop_command: kill, logs_command: logs } = context;
  if (selected.kind === "service" && port !== null && runs(selected.service)) {
    const url = leaseUrl(selected.service, port);
    listed.push({ id: "open", label: `Open localhost:${String(port)}`, run: () => input.openLocalhost(url) });
  }
  // While text is selected, the menu bar leaves ⌘C to the standard Copy.
  const copyKey = context.text_selected ? undefined : KEYS["copy-main-value"];
  if (kill !== null) {
    listed.push({
      id: "kill",
      label: `Copy ${kill}`,
      keys: copyKey,
      run: () => copy(kill, `Copied ${kill}`),
    });
  }
  if (port !== null) {
    listed.push({
      id: "port",
      label: `Copy port ${String(port)}`,
      // ⌘C copies the command of a Foreign process rather than its port.
      keys: kill === null ? copyKey : undefined,
      run: () => copy(String(port), `Copied port ${String(port)}`),
    });
  }
  if (logs !== null) {
    listed.push({ id: "logs", label: "Copy Logs Command", run: () => copy(logs, "Copied the logs command") });
  }
  if (context.mark_seen) {
    listed.push({ id: "mark-seen", label: "Mark as Seen", run: () => choose("mark-seen") });
  }
  if (context.find) {
    listed.push({
      id: "find",
      label: "Find in Output",
      keys: KEYS["find-in-output"],
      run: () => choose("find-in-output"),
    });
  }
  if (named === null) {
    return listed;
  }
  // What Enter did comes first, so that ⌘K then Enter does the same. It may be a command to copy, which the menu bar
  // does not hold.
  const same = listed.find((action) => action.label === named.label);
  return [
    same ?? { id: "named", label: named.label, run: named.run },
    ...listed.filter((action) => action !== same),
  ];
}

function worktreeActions(input: PanelInput, path: string): PanelAction[] {
  const { context, choose, copy } = input;
  const actions: PanelAction[] = [
    {
      id: "editor",
      label: "Open in Editor",
      keys: KEYS["open-in-editor"],
      run: () => choose("open-in-editor"),
    },
    {
      id: "terminal",
      label: "Open in Terminal",
      keys: KEYS["open-in-terminal"],
      run: () => choose("open-in-terminal"),
    },
    { id: "reveal", label: "Reveal in Finder", run: () => choose("reveal-in-finder") },
    { id: "path", label: "Copy Path", keys: KEYS["copy-path"], run: () => copy(path, "Copied the path") },
  ];
  const { slug } = context;
  if (slug !== null) {
    actions.push({ id: "slug", label: "Copy Slug", run: () => copy(slug, `Copied slug ${slug}`) });
  }
  actions.push(
    { id: "check", label: "Check This Worktree", run: () => input.check(path) },
    { id: "release", label: "Release Worktree…", destructive: true, run: () => choose("release") },
  );
  return actions;
}

function procly(input: PanelInput): PanelAction[] {
  const { choose } = input;
  const actions: PanelAction[] = [
    { id: "overview", label: "Overview", keys: KEYS.overview, run: () => choose("overview") },
    { id: "doctor", label: "Doctor", keys: KEYS.doctor, run: () => choose("doctor") },
    { id: "orphans", label: "Orphans", run: () => choose("orphans") },
    { id: "refresh", label: "Refresh", keys: KEYS.refresh, run: input.refresh },
    { id: "settings", label: "Settings", keys: KEYS.settings, run: input.openSettings },
  ];
  if (input.drawer.drawn) {
    actions.push({
      id: "show-output",
      label: input.drawer.open ? "Hide Output" : "Show Output",
      keys: KEYS["show-output"],
      run: () => choose("show-output"),
    });
  }
  return actions;
}

/** Each Worktree, then the Jobs outside any Repository while there are some, as the sidebar lists them. */
function goTo(input: PanelInput): PanelAction[] {
  const { worktrees, needsYou, openWorktreeScreen, outsideJobs, openOutside } = input;
  const actions: PanelAction[] = worktrees.map((worktree) => {
    const lines = needsYou.filter((line) => line.worktree === worktree.path).length;
    return {
      id: `go:${worktree.path}`,
      label: basename(worktree.path),
      sub: lines === 0 ? (worktree.branch ?? undefined) : needsYouCount(lines),
      run: () => openWorktreeScreen(worktree.path),
    };
  });
  if (outsideJobs > 0) {
    actions.push({ id: "outside", label: "Outside Repositories", run: openOutside });
  }
  return actions;
}

/** The entries of the panel, section by section, a section without an entry left out. */
export function panelSections(input: PanelInput): PanelSection[] {
  const { selected, context } = input;
  const { screen, named } = input;
  return [
    // A screen with no item to pick has its own primary action, which comes first as that of an item does.
    ...(screen === null || named === null
      ? []
      : [{ title: screen, from: screen, actions: [{ id: "named", label: named.label, run: named.run }] }]),
    ...(selected === null
      ? []
      : [
          {
            title: `${itemName(selected)} in ${input.nameOf(placeOf(selected))}`,
            // A result found by typing says it as the bottom bar does.
            from: `${itemName(selected)} · ${input.nameOf(placeOf(selected))}`,
            actions: itemActions(input, selected),
          },
        ]),
    ...(context.worktree === null
      ? []
      : [
          {
            title: `Worktree ${basename(context.worktree)}`,
            from: "Worktree",
            actions: worktreeActions(input, context.worktree),
          },
        ]),
    { title: "Procly", from: "Procly", actions: procly(input) },
    { title: "Go to", from: "Go to", actions: goTo(input) },
  ].filter((section) => section.actions.length > 0);
}
