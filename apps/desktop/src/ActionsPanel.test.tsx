import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type NeedsYou, type Update } from "./daemon";
import { MENU_CHOICE } from "./menu";
import { OPEN_SETTINGS } from "./settings";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { Response } from "./protocol/Response";

const AT = Date.UTC(2026, 10, 5, 19, 35, 0);
const MAIN = "/p/work/acme/web";
const FIX = "/p/work/acme/web-fix";

/**
 * The Main worktree with one healthy Service, and a Worktree with a Service of each kind, a failed Job, a Foreign
 * process and an Isolated Compose service.
 */
const scene: Response = {
  response: "status",
  repositories: [
    {
      git_common_dir: `${MAIN}/.git`,
      worktrees: [
        {
          path: MAIN,
          slug: "web",
          main: true,
          branch: "main",
          listed: true,
          services: [
            {
              service: "docs",
              port: 18700,
              reattached: false,
              started_at: AT - 30_000,
              restartable: true,
              state: "healthy",
            },
          ],
          jobs: [],
        },
        {
          path: FIX,
          slug: "web_fix",
          main: false,
          branch: "fix/login",
          listed: true,
          services: [
            {
              service: "web",
              port: 18731,
              reattached: false,
              started_at: AT - 60_000,
              restartable: true,
              state: "healthy",
            },
            {
              service: "api",
              port: 18732,
              reattached: false,
              started_at: AT - 120_000,
              restartable: true,
              state: "ended",
              end: { kind: "exited", code: 1 },
            },
            {
              service: "worker",
              port: null,
              reattached: false,
              started_at: 0,
              restartable: false,
              state: "stopped",
            },
          ],
          jobs: [
            {
              id: "a4e2ea77",
              command: "sh -c 'exit 3'",
              cwd: FIX,
              state: "ended",
              end: { kind: "exited", code: 3 },
            },
          ],
          foreign: [{ kind: "process", pid: 4812, command: "node server.js", ports: [3000] }],
          containers: [{ service: "cache", project: "web_fix", compose: "redis", port: 18740 }],
        },
      ],
    },
  ],
  jobs_outside_repositories: [],
};

const needsYou: NeedsYou[] = [
  {
    kind: "service",
    worktree: FIX,
    service: "api",
    started_at: AT - 120_000,
    end: { kind: "exited", code: 1 },
  },
  { kind: "job", worktree: FIX, id: "a4e2ea77", command: "sh -c 'exit 3'", end: { kind: "exited", code: 3 } },
];

/** A command the window sent, with what it sent along. */
interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side: every command the window sends is kept. */
function rust(response: Response = scene): Call[] {
  const calls: Call[] = [];
  const update: Update = { at_ms: AT, response, needs_you: needsYou, seen: [] };
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      switch (command) {
        case "last_update":
          return update;
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "preview_release":
          return new Promise<void>(() => undefined);
        case "restart_service":
          return { response: "up", services: [] };
        case "stop_service":
          return { response: "down", stopped: [] };
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
        case "mark_seen":
        case "open_worktree":
        case "open_localhost":
        case "reveal_worktree":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return calls;
}

/** The window on the Overview, once it has read the Daemon. */
async function open(): Promise<void> {
  render(<App store={createDaemonStore()} />);
  await screen.findByRole("region", { name: "Overview" });
}

/** Chooses `choice` in the menu bar, as a click or its key equivalent does. */
async function choose(choice: MenuChoice): Promise<void> {
  await act(async () => {
    await emit(MENU_CHOICE, choice);
  });
}

const panel = (): HTMLElement => screen.getByRole("dialog", { name: "Actions" });
const queryPanel = (): HTMLElement | null => screen.queryByRole("dialog", { name: "Actions" });

/** What an entry reads, without the Enter hint the highlighted one carries. */
const reads = (option: HTMLElement): string => (option.textContent ?? "").replace("↵", "");

/** The entries of the panel, by the title of their section, in the order they are drawn. */
function sections(): Record<string, string[]> {
  const found: Record<string, string[]> = {};
  for (const group of within(panel()).getAllByRole("group")) {
    found[group.getAttribute("aria-label") ?? ""] = within(group).getAllByRole("option").map(reads);
  }
  return found;
}

/** Picks the tile named `name` in the group of the Worktree whose folder is `folder`, on the Overview. */
function pick(folder: string, name: string): HTMLElement {
  const overview = screen.getByRole("region", { name: "Overview" });
  const heading = within(overview).getByRole("heading", { name: folder, level: 3 });
  const group = within(heading.closest("section") as HTMLElement);
  const picker = group.getByText(name, { selector: ".tile-name" }).closest("button") as HTMLElement;
  fireEvent.click(picker);
  return picker;
}

const WORKTREE = [
  "Open in Editor⌘E",
  "Open in Terminal⌘T",
  "Reveal in Finder",
  "Copy Path⌥⌘C",
  "Copy Slug",
  "Check This Worktree",
  "Release Worktree…",
];
const PROCLY = ["Overview⌘0", "Doctor⇧⌘D", "Orphans", "Refresh⌘R", "Settings⌘,"];
const GO_TO = ["webmain", "web-fix2 need you"];

describe("the Actions panel", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("opens on ⌘K with the Procly and Go to entries when nothing is selected", async () => {
    rust();
    await open();
    expect(queryPanel()).not.toBeInTheDocument();

    await choose("actions");

    expect(sections()).toEqual({ Procly: [...PROCLY, "Show Output⌘J"], "Go to": GO_TO });
  });

  // Each list is written out, what the menu bar allows for the selection is what the panel offers, after what Enter
  // did on it.
  it.each<[string, string, string[]]>([
    [
      "a healthy Service that listens, what Enter did first",
      "web",
      [
        "Open localhost:18731",
        "Restart",
        "Stop⌘.",
        "Copy port 18731⌘C",
        "Copy Logs Command",
        "Find in Output⌘F",
      ],
    ],
    [
      "a failed Service, which holds its port and no longer listens",
      "api",
      ["Restart", "Copy port 18732⌘C", "Copy Logs Command", "Mark as Seen", "Find in Output⌘F"],
    ],
    ["a Service that never ran", "worker", ["Copy Up Command", "Copy Logs Command", "Find in Output⌘F"]],
    ["a failed Job", "sh -c 'exit 3'", ["Mark as Seen", "Copy Logs Command", "Find in Output⌘F"]],
    [
      "an Isolated Compose service",
      "cache",
      ["Copy port 18740⌘C", "Stop⌘.", "Copy Logs Command", "Find in Output⌘F"],
    ],
    ["a Foreign process", "node server.js", ["Copy kill 4812⌘C", "Copy port 3000"]],
  ])("offers on %s the actions of its item and of its Worktree", async (_, name, item) => {
    rust();
    await open();
    pick("web-fix", name);

    await choose("actions");

    expect(sections()).toEqual({
      [`${name} in web-fix`]: item,
      "Worktree web-fix": WORKTREE,
      Procly: [...PROCLY, expect.stringMatching(/^(Show|Hide) Output⌘J$/)],
      "Go to": GO_TO,
    });
  });

  it("offers the Worktree on screen while nothing is picked there, as the menu bar does", async () => {
    rust();
    await open();
    fireEvent.click(screen.getByRole("button", { name: /^web-fix,/ }));
    await screen.findByRole("heading", { name: "web-fix", level: 2 });

    await choose("actions");

    expect(Object.keys(sections())).toEqual(["Worktree web-fix", "Procly", "Go to"]);
    expect(sections()["Worktree web-fix"]).toEqual(WORKTREE);
  });

  it("tells 2 Worktrees of one folder name apart, as the bars do", async () => {
    const twin = (repository: string) => ({
      git_common_dir: `/p/work/${repository}/web/.git`,
      worktrees: [
        {
          path: `/p/work/${repository}/web`,
          slug: "web",
          main: true,
          branch: "main",
          listed: true,
          services: [],
          jobs: [],
          containers: [],
        },
      ],
    });
    rust({
      response: "status",
      repositories: [twin("acme"), twin("globex")],
      jobs_outside_repositories: [],
    });
    await open();
    const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
    // Each sits under the name of its Repository, `acme` first.
    fireEvent.click(within(sidebar).getAllByRole("button", { name: /^web,/ })[1] as HTMLElement);

    await choose("actions");

    // Both Repositories read `web` too, so the path is what is left to tell them apart.
    expect(sections()["Go to"]).toEqual(["web (/p/work/acme/web)main", "web (/p/work/globex/web)main"]);
    expect(Object.keys(sections())).toContain("Worktree web (/p/work/globex/web)");
  });
});

/** Types `query` in the field of the panel, in the place of what it held. */
function type(query: string): void {
  fireEvent.change(within(panel()).getByRole("combobox", { name: "Search for actions" }), {
    target: { value: query },
  });
}

/** The labels of the entries on show, best first. */
const ranked = (): string[] =>
  within(panel())
    .queryAllByRole("option")
    .map((option) => option.querySelector(".actions-label")?.textContent ?? "");

describe("typing in the Actions panel", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  async function openOn(name: string): Promise<Call[]> {
    const calls = rust();
    await open();
    pick("web-fix", name);
    await choose("actions");
    return calls;
  }

  it("ranks Restart first for rst", async () => {
    await openOn("web");

    type("rst");

    expect(ranked()[0]).toBe("Restart");
  });

  it("ranks letters spread over word starts before letters spread inside words", async () => {
    await openOn("web");

    type("oit");

    // "Open in Editor" is the shorter of the 2 and holds the 3 letters, its last one inside a word.
    expect(ranked().slice(0, 2)).toEqual(["Open in Terminal", "Open in Editor"]);
  });

  it("ranks a word found later in a label before a shorter label that holds it inside a word", async () => {
    await openOn("web");

    type("in");

    expect(ranked()[0]).toBe("Open in Editor");
    expect(ranked()).toContain("Settings");
  });

  it("ranks a word start before the middle of a word", async () => {
    await openOn("web");

    type("or");

    // Doctor comes first in the list, and only holds the 2 letters inside a word.
    expect(ranked()[0]).toBe("Orphans");
    expect(ranked()).toContain("Doctor");
  });

  it("holds Release back under 4 characters, then ranks it as any other", async () => {
    await openOn("web");

    type("rel");
    expect(ranked()[0]).toBe("Reveal in Finder");
    expect(ranked().at(-1)).toBe("Release Worktree…");

    // Spaces are not characters typed.
    type("r el");
    expect(ranked()[0]).not.toBe("Release Worktree…");

    type("rele");
    expect(ranked()[0]).toBe("Release Worktree…");
  });

  const commands = (calls: Call[]): string[] => calls.map((call) => call.command);

  // "rel" also answers "Reveal in Finder": "lwk" is what only Release holds.
  it("lists Release alone under 4 characters without highlighting it, so that Enter runs nothing", async () => {
    const calls = await openOn("web");

    type("lwk");

    expect(ranked()).toEqual(["Release Worktree…"]);
    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
    expect(field()).not.toHaveAttribute("aria-activedescendant");
    expect(hints()).toEqual([]);

    await press("Enter");

    expect(panel()).toBeInTheDocument();
    expect(commands(calls)).not.toContain("preview_release");
  });

  it.each(["ArrowDown", "ArrowUp"])(
    "highlights it once %s moves onto it, and Enter runs it",
    async (arrow) => {
      const calls = await openOn("web");
      type("lwk");

      await press(arrow);

      expect(highlighted()).toBe("Release Worktree…");
      expect(hints()).toHaveLength(1);
      await press("Enter");
      expect(commands(calls)).toContain("preview_release");
    },
  );

  it("leaves it without the highlight under the pointer, which an arrow alone gives it", async () => {
    const calls = await openOn("web");
    type("lwk");

    fireEvent.mouseMove(within(panel()).getByRole("option"));
    await press("Enter");

    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
    expect(commands(calls)).not.toContain("preview_release");
  });

  it("highlights it as any other from 4 characters on", async () => {
    await openOn("web");

    type("work");

    expect(highlighted()).toBe("Release Worktree…");
  });

  it("says that nothing answers letters no entry holds", async () => {
    await openOn("web");

    type("zzz");

    expect(ranked()).toEqual([]);
    expect(within(panel()).getByText('No action matches "zzz"')).toBeInTheDocument();
  });

  it("gives the sections back once the field is empty again", async () => {
    await openOn("web");

    type("rst");
    type("");

    expect(Object.keys(sections())).toEqual(["web in web-fix", "Worktree web-fix", "Procly", "Go to"]);
  });
});

const field = (): HTMLElement => within(panel()).getByRole("combobox", { name: "Search for actions" });
const bar = (): HTMLElement => screen.getByRole("contentinfo", { name: "Action bar" });
/** The label of the highlighted entry. */
const highlighted = (): string =>
  within(panel()).getByRole("option", { selected: true }).querySelector(".actions-label")?.textContent ?? "";
/** Every "↵" the window shows. */
const hints = (): HTMLElement[] => screen.queryAllByText("↵");

/** Presses `key` on what has the focus. */
async function press(key: string, init: KeyboardEventInit = {}): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });
  });
}

describe("the keyboard in the Actions panel", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  /** Picks `name`, with the focus on its tile as the arrows leave it, then opens the panel. */
  async function openFrom(name: string): Promise<{ calls: Call[]; picker: HTMLElement }> {
    const calls = rust();
    await open();
    const picker = pick("web-fix", name);
    picker.focus();
    await choose("actions");
    return { calls, picker };
  }

  it("takes the focus in its field, and moves the highlight with the arrows within its ends", async () => {
    await openFrom("web");

    expect(field()).toHaveFocus();
    expect(highlighted()).toBe("Open localhost:18731");
    await press("ArrowUp");
    expect(highlighted()).toBe("Open localhost:18731");
    await press("ArrowDown");
    expect(highlighted()).toBe("Restart");
    await press("ArrowDown");
    await press("ArrowUp");
    expect(highlighted()).toBe("Restart");
  });

  it("shows one Enter hint, on the highlighted entry, while the bar hides its own", async () => {
    const calls = rust();
    await open();
    pick("web-fix", "web");
    expect(within(bar()).getByRole("button", { name: "Open localhost:18731" })).toBeInTheDocument();
    expect(hints()).toHaveLength(1);

    await choose("actions");
    await press("ArrowDown");

    expect(within(bar()).queryByRole("button", { name: "Open localhost:18731" })).not.toBeInTheDocument();
    expect(hints()).toHaveLength(1);
    expect(within(panel()).getByRole("option", { selected: true })).toContainElement(hints()[0] ?? null);

    await press("Escape");

    expect(within(bar()).getByRole("button", { name: "Open localhost:18731" })).toBeInTheDocument();
    expect(calls.map((call) => call.command)).not.toContain("open_localhost");
  });

  it("closes on Escape and gives the focus back where it was", async () => {
    const { picker } = await openFrom("web");

    await press("Escape");

    expect(queryPanel()).not.toBeInTheDocument();
    expect(picker).toHaveFocus();
  });

  it("closes on a second ⌘K and gives the focus back", async () => {
    const { picker } = await openFrom("web");

    await choose("actions");

    expect(queryPanel()).not.toBeInTheDocument();
    expect(picker).toHaveFocus();
  });

  it("runs the highlighted entry on Enter, closes, and gives the focus back", async () => {
    const { calls, picker } = await openFrom("web");

    await press("ArrowDown");
    await press("Enter");

    expect(queryPanel()).not.toBeInTheDocument();
    expect(calls.filter((call) => call.command === "restart_service")).toEqual([
      { command: "restart_service", args: { service: "web", cwd: FIX } },
    ]);
    expect(calls.map((call) => call.command)).not.toContain("open_localhost");
    expect(picker).toHaveFocus();
  });

  it("keeps Enter from the primary action of the bar while it is open", async () => {
    const { calls } = await openFrom("web");

    await act(async () => {
      fireEvent.keyDown(document.body, { key: "Enter" });
    });

    expect(calls.map((call) => call.command)).not.toContain("open_localhost");
  });

  it("closes on a press outside, and leaves the focus alone", async () => {
    const { picker } = await openFrom("web");

    fireEvent.mouseDown(screen.getByRole("main"));

    expect(queryPanel()).not.toBeInTheDocument();
    expect(picker).not.toHaveFocus();
  });

  it("closes when the menu bar chooses something else, and leaves the focus to it", async () => {
    await openFrom("web");

    await choose("find-in-output");

    expect(queryPanel()).not.toBeInTheDocument();
    expect(screen.getByRole("searchbox", { name: "Find in output" })).toHaveFocus();
  });

  it("closes when the menu opens Settings", async () => {
    await openFrom("web");

    await act(async () => {
      await emit(OPEN_SETTINGS);
    });

    expect(queryPanel()).not.toBeInTheDocument();
  });

  it("is not there any more once the Daemon that took the whole window answers again", async () => {
    await openFrom("web");
    const update: Update = { at_ms: AT, response: scene, needs_you: needsYou, seen: [] };

    await act(async () => {
      await emit("daemon-update", {
        at_ms: AT,
        failure: { kind: "protocol_mismatch", daemon: 1, app: 2, message: "" },
        needs_you: [],
        seen: [],
      });
    });
    await act(async () => {
      await emit("daemon-update", update);
    });

    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(queryPanel()).not.toBeInTheDocument();
  });

  it("keeps Tab in its field", async () => {
    await openFrom("web");

    expect(fireEvent.keyDown(field(), { key: "Tab" })).toBe(false);
  });

  it("runs nothing on an Enter that is held", async () => {
    const { calls } = await openFrom("web");

    await press("Enter", { repeat: true });

    expect(panel()).toBeInTheDocument();
    expect(calls.map((call) => call.command)).not.toContain("open_localhost");
  });

  it("highlights the first result again when what is typed changes", async () => {
    await openFrom("web");
    await press("ArrowDown");

    type("o");
    await press("ArrowDown");
    type("or");

    expect(highlighted()).toBe("Orphans");
  });

  it("keeps the highlight on its entry when a new answer of the Daemon adds or removes others", async () => {
    await openFrom("web");
    await press("ArrowDown");
    const starting = structuredClone(scene) as Extract<Response, { response: "status" }>;
    Object.assign(starting.repositories[0]?.worktrees[1]?.services[0] ?? {}, { state: "starting" });

    await act(async () => {
      await emit("daemon-update", { at_ms: AT, response: starting, needs_you: needsYou, seen: [] });
    });

    // Open localhost stays listed while the Service starts, and is no longer what Enter did first.
    expect(within(panel()).getAllByRole("option")[0]).toHaveTextContent("Restart");
    expect(highlighted()).toBe("Restart");
  });

  it("moves the highlight with the pointer, which never takes the focus from the field", async () => {
    await openFrom("web");
    const stop = within(panel()).getByRole("option", { name: /^Stop/ });

    fireEvent.mouseMove(stop);

    expect(highlighted()).toBe("Stop");
    expect(fireEvent.mouseDown(stop)).toBe(false);
  });

  it("scrolls the highlighted entry into view", async () => {
    const scrolled: string[] = [];
    const spy = vi.spyOn(Element.prototype, "scrollIntoView").mockImplementation(function into(
      this: Element,
    ) {
      scrolled.push(this.textContent ?? "");
    });
    await openFrom("web");

    await press("ArrowDown");

    expect(scrolled.at(-1)).toContain("Restart");
    spy.mockRestore();
  });

  it("stays shut while a sheet is open", async () => {
    rust();
    await open();
    fireEvent.click(screen.getByRole("button", { name: /^web-fix,/ }));
    await screen.findByRole("heading", { name: "web-fix", level: 2 });
    await choose("release");

    await choose("actions");

    expect(queryPanel()).not.toBeInTheDocument();
  });

  it("opens and closes from the Actions button of the bar", async () => {
    rust();
    await open();
    const button = within(bar()).getByRole("button", { name: /^Actions/ });
    expect(button).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(button);
    expect(panel()).toBeInTheDocument();
    expect(button).toHaveAttribute("aria-expanded", "true");

    fireEvent.mouseDown(button);
    fireEvent.click(button);
    expect(queryPanel()).not.toBeInTheDocument();
  });
});

/** A copy of the scene that `change` has altered, the Main worktree first. */
function altered(
  change: (worktrees: Extract<Response, { response: "status" }>["repositories"][number]["worktrees"]) => void,
): Response {
  const answer = structuredClone(scene) as Extract<Response, { response: "status" }>;
  change(answer.repositories.flatMap((repository) => repository.worktrees));
  return answer as Response;
}

/** The scene with `state` in the place of the state of the `docs` Service of the Main worktree, which listens. */
const docsIn = (state: object): Response =>
  altered((worktrees) => {
    Object.assign(worktrees[0]?.services[0] ?? {}, state);
  });

const composeWithoutPort = altered((worktrees) => {
  Object.assign(worktrees[1]?.containers?.[0] ?? {}, { port: null });
});

/** What no entry of the panel may send by itself. */
const ACTS = ["restart_service", "stop_service"];

describe("the Actions panel over what is on screen", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  const type = (typed: string): void => {
    fireEvent.change(screen.getByRole("combobox"), { target: { value: typed } });
  };

  it("names the Worktree of an item on an entry found by typing, as the bar does", async () => {
    rust();
    await open();
    pick("web-fix", "api");
    await choose("actions");

    type("restart");

    expect(reads(within(panel()).getByRole("option", { selected: true }))).toBe("Restartapi · web-fix");
  });

  it("tells apart 2 Worktrees of one folder name on the entries of an item, as the bar does", async () => {
    const twinned = structuredClone(scene) as Extract<Response, { response: "status" }>;
    twinned.repositories.push({
      git_common_dir: "/p/work/globex/.git",
      worktrees: [
        {
          path: "/p/work/globex/web-fix",
          slug: "web_fix",
          main: false,
          branch: "web-fix",
          listed: true,
          services: [],
          jobs: [],
        },
      ],
    });
    rust(twinned);
    await open();
    pick("web-fix", "api");
    await choose("actions");

    // The Repository of the picked one, named after the directory that holds its `.git`, tells them apart.
    expect(Object.keys(sections())[0]).toBe("api in web-fix (web)");
    type("restart");
    expect(reads(within(panel()).getByRole("option", { selected: true }))).toBe("Restartapi · web-fix (web)");
  });

  it("never highlights Release Worktree for letters it only holds apart", async () => {
    const calls = rust();
    await open();
    pick("web-fix", "node server.js");
    await choose("actions");

    type("rest");

    expect(within(panel()).getByRole("option", { name: "Release Worktree…Worktree" })).toHaveAttribute(
      "aria-selected",
      "false",
    );
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });
    expect(calls.map((call) => call.command)).not.toContain("preview_release");

    type("release w");
    expect(reads(within(panel()).getByRole("option", { selected: true }))).toBe("Release Worktree…Worktree");
  });

  it("gives the text selected in the page back once it closes", async () => {
    rust();
    await open();
    const heading = screen.getByRole("heading", { name: "Overview" });
    const range = document.createRange();
    range.selectNodeContents(heading);
    document.getSelection()?.removeAllRanges();
    document.getSelection()?.addRange(range);
    await choose("actions");
    // What the focus of the field does in a webview, and jsdom does not.
    document.getSelection()?.removeAllRanges();

    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });

    expect(document.getSelection()?.toString()).toBe("Overview");
  });
});

describe("Enter after ⌘K while the bar names nothing", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it.each<[string, Response, string, string, string]>([
    ["a healthy Service with no port", docsIn({ port: null }), "web", "docs", "Restart"],
    ["a starting Service", docsIn({ state: "starting" }), "web", "docs", "Restart"],
    ["a restarting Service", docsIn({ state: "restarting" }), "web", "docs", "Restart"],
    [
      "a Service that ended with a code 0",
      docsIn({ state: "ended", end: { kind: "exited", code: 0 }, port: null }),
      "web",
      "docs",
      "Restart",
    ],
    ["a Compose container with no port", composeWithoutPort, "web-fix", "cache", "Stop"],
  ])("does nothing on %s, until an arrow moves onto an entry", async (_, response, folder, name, first) => {
    const written = clipboard();
    const calls = rust(response);
    await open();
    pick(folder, name);
    await choose("actions");

    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
    expect(hints()).toEqual([]);
    await press("Enter");

    expect(panel()).toBeInTheDocument();
    expect(calls.filter((call) => ACTS.includes(call.command))).toEqual([]);
    expect(written).toEqual([]);

    await press("ArrowDown");
    expect(highlighted()).toBe(first);
    await press("Enter");
    expect(calls.filter((call) => ACTS.includes(call.command))).toHaveLength(1);
  });

  it("highlights nothing with nothing selected", async () => {
    rust();
    await open();

    await choose("actions");

    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
    expect(hints()).toEqual([]);
  });

  it("highlights the entry the pointer moves onto", async () => {
    rust(docsIn({ port: null }));
    await open();
    pick("web", "docs");
    await choose("actions");

    fireEvent.mouseMove(within(panel()).getByRole("option", { name: /^Stop/ }));

    expect(highlighted()).toBe("Stop");
  });

  it("highlights the best match of what is typed, which asks for it", async () => {
    rust(docsIn({ port: null }));
    await open();
    pick("web", "docs");
    await choose("actions");

    type("rst");
    expect(highlighted()).toBe("Restart");

    type("");
    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
  });

  it("takes the highlight away once a new answer leaves the bar with nothing to name", async () => {
    const calls = rust();
    await open();
    pick("web", "docs");
    await choose("actions");
    expect(highlighted()).toBe("Open localhost:18700");

    await act(async () => {
      await emit("daemon-update", {
        at_ms: AT,
        response: docsIn({ state: "starting" }),
        needs_you: needsYou,
        seen: [],
      });
    });
    await press("Enter");

    expect(within(panel()).queryByRole("option", { selected: true })).not.toBeInTheDocument();
    expect(calls.filter((call) => ACTS.includes(call.command))).toEqual([]);
  });
});

describe("a press inside the Actions panel", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  // jsdom moves no focus on a press: a press whose default is prevented leaves it in the field.
  it("leaves the focus in the field, wherever it lands but the field itself", async () => {
    rust();
    await open();
    pick("web-fix", "web");
    await choose("actions");

    const within_ = within(panel());
    for (const target of [panel(), within_.getByText("⌘K"), within_.getByRole("listbox")]) {
      expect(fireEvent.mouseDown(target), target.outerHTML.slice(0, 80)).toBe(false);
    }
    // The field keeps its own press, which places the caret.
    expect(fireEvent.mouseDown(field())).toBe(true);
    type("zzz");
    expect(fireEvent.mouseDown(within_.getByText('No action matches "zzz"'))).toBe(false);
  });
});

describe("the ⌘C keycap", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  // The text selected here is what was typed: jsdom drops a selection of the page when the field takes the focus.
  it.each<[string, string]>([
    ["web", "Copy port 18731"],
    ["node server.js", "Copy kill 4812"],
  ])("leaves the entry of %s while text is selected, which ⌘C then copies", async (name, label) => {
    rust();
    await open();
    pick("web-fix", name);
    await choose("actions");
    type("copy");
    const entry = (): HTMLElement => within(panel()).getByRole("option", { name: new RegExp(label) });
    expect(entry()).toHaveTextContent("⌘C");

    await act(async () => {
      (field() as HTMLInputElement).setSelectionRange(0, 4);
      document.dispatchEvent(new Event("selectionchange"));
    });

    expect(entry()).not.toHaveTextContent("⌘C");
  });
});

/** A clipboard that keeps what is written to it. */
function clipboard(): string[] {
  const written: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        written.push(text);
        return Promise.resolve();
      },
    },
  });
  return written;
}

/** Runs the entry labelled `label` of the open panel. */
async function run(label: string): Promise<void> {
  const option = within(panel())
    .getAllByRole("option")
    .find((candidate) => candidate.querySelector(".actions-label")?.textContent === label);
  await act(async () => {
    fireEvent.click(option as HTMLElement);
  });
}

describe("what the entries of the Actions panel do", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  async function openOn(name: string): Promise<Call[]> {
    const calls = rust();
    await open();
    pick("web-fix", name);
    await choose("actions");
    return calls;
  }

  const sent = (calls: Call[], command: string): unknown[] =>
    calls.filter((call) => call.command === command).map((call) => call.args);

  it.each<[string, string, string, unknown]>([
    ["web", "Restart", "restart_service", { service: "web", cwd: FIX }],
    ["web", "Stop", "stop_service", { service: "web", cwd: FIX }],
    ["web", "Open localhost:18731", "open_localhost", { url: "http://localhost:18731" }],
    ["web", "Open in Editor", "open_worktree", { path: FIX, with: "editor" }],
    ["web", "Open in Terminal", "open_worktree", { path: FIX, with: "terminal" }],
    ["web", "Reveal in Finder", "reveal_worktree", { path: FIX }],
    ["web", "Release Worktree…", "preview_release", { path: FIX }],
    ["api", "Mark as Seen", "mark_seen", { key: { kind: "service", worktree: FIX, service: "api" } }],
    ["cache", "Stop", "stop_service", { service: "cache", cwd: FIX }],
  ])("on %s, %s sends what the app already sends", async (name, label, command, args) => {
    const calls = await openOn(name);

    await run(label);

    expect(queryPanel()).not.toBeInTheDocument();
    expect(sent(calls, command)).toMatchObject([args as object]);
  });

  it.each<[string, string, string, string]>([
    ["web", "Copy port 18731", "18731", "Copied port 18731"],
    ["web", "Copy Logs Command", "(cd /p/work/acme/web-fix && procly logs web)", "Copied the logs command"],
    ["web", "Copy Path", FIX, "Copied the path"],
    ["web", "Copy Slug", "web_fix", "Copied slug web_fix"],
    ["node server.js", "Copy kill 4812", "kill 4812", "Copied kill 4812"],
    ["worker", "Copy Up Command", "(cd /p/work/acme/web-fix && procly up worker)", "Copied the up command"],
  ])("on %s, %s copies and says so", async (name, label, text, toast) => {
    const written = clipboard();
    await openOn(name);

    await run(label);

    expect(written).toEqual([text]);
    expect(await screen.findByText(toast)).toBeInTheDocument();
  });

  it("finds in the output of the selection, with the focus in the field of Find", async () => {
    await openOn("web");

    await run("Find in Output");

    expect(screen.getByRole("searchbox", { name: "Find in output" })).toHaveFocus();
  });

  it.each<[string, string]>([
    ["Overview", "Overview"],
    ["Doctor", "Doctor"],
    ["Orphans", "Orphans"],
  ])("goes to %s", async (label, region) => {
    await openOn("web");

    await run(label);

    expect(screen.getByRole("region", { name: region })).toBeInTheDocument();
  });

  it("goes to Settings", async () => {
    await openOn("web");

    await run("Settings");

    expect(screen.getByRole("heading", { name: "Settings", level: 2 })).toBeInTheDocument();
  });

  it("goes to a Worktree, and checks it", async () => {
    const calls = await openOn("web");

    await run("web");
    expect(
      within(screen.getByRole("main")).getByRole("heading", { name: "web", level: 2 }),
    ).toBeInTheDocument();

    await choose("actions");
    const before = sent(calls, "doctor").length;
    await run("Check This Worktree");

    expect(sent(calls, "doctor").slice(before)).toContainEqual({ cwd: MAIN });
  });

  it("refreshes what the Refresh of the title bar refreshes", async () => {
    const calls = await openOn("web");
    const [doctors, orphans] = [sent(calls, "doctor").length, sent(calls, "list_orphans").length];

    await run("Refresh");

    expect(sent(calls, "refresh")).toHaveLength(1);
    expect(sent(calls, "doctor").length).toBeGreaterThan(doctors);
    expect(sent(calls, "list_orphans").length).toBeGreaterThan(orphans);
  });

  it("shows and hides the Output drawer", async () => {
    // A failure that is not Seen opens the drawer by itself.
    await openOn("web");

    await run("Hide Output");
    await choose("actions");

    expect(sections().Procly).toContain("Show Output⌘J");
  });

  it("goes to the Jobs outside any Repository while one runs", async () => {
    rust({
      ...scene,
      jobs_outside_repositories: [{ id: "c0ffee00", command: "npx serve", cwd: "/p/site", state: "running" }],
    } as Response);
    await open();
    await choose("actions");

    await run("Outside Repositories");

    expect(
      within(screen.getByRole("main")).getByRole("region", { name: "Outside Repositories" }),
    ).toBeInTheDocument();
  });
});
