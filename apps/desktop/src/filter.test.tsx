import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type NeedsYou, type Update } from "./daemon";
import recorded from "./fixtures/status-tiles.json";
import { MENU_CHOICE } from "./menu";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { MenuContext } from "./protocol/MenuContext";
import type { Response } from "./protocol/Response";
import { tileParts } from "./test-rows";

const tiles = recorded as Response;

/** When the poller read the answer. */
const AT = Date.UTC(2026, 10, 5, 19, 35, 0);

function answered(response: Response, needsYou: NeedsYou[] = []): Update {
  return { at_ms: AT, response, needs_you: needsYou, seen: [] };
}

/** Plays the Rust side of a window that follows one answer, keeping the name of every command the window sends. */
function rust(update: Update): string[] {
  const sent: string[] = [];
  mockIPC(
    (command) => {
      sent.push(command);
      switch (command) {
        case "last_update":
          return update;
        case "follow_logs":
        case "preview_release":
          return new Promise<void>(() => undefined);
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return sent;
}

async function overview(update: Update = answered(tiles)): Promise<HTMLElement> {
  rust(update);
  render(<App store={createDaemonStore()} />);
  return screen.findByRole("region", { name: "Overview" });
}

/** Presses a key where the focus is, `true` when the window left its default action to the webview. */
function press(key: string): boolean {
  return fireEvent.keyDown(document.activeElement ?? document.body, { key });
}

/**
 * Types as a keyboard does: each key goes where the focus is, and a key the window did not take writes its character in
 * the field that has the focus, which jsdom does not do by itself.
 */
function type(text: string): void {
  for (const key of text) {
    const notTaken = press(key);
    // A webview writes in the field that has the focus once the key is handled, wherever it was pressed.
    const target = document.activeElement;
    if (notTaken && target instanceof HTMLInputElement) {
      fireEvent.change(target, { target: { value: target.value + key } });
    }
  }
}

function field(): HTMLInputElement {
  return screen.getByRole<HTMLInputElement>("textbox", { name: "Filter this screen" });
}

/** The names on the tiles of the screen, in order. */
function names(pane: HTMLElement): (string | undefined)[] {
  return [...pane.querySelectorAll<HTMLElement>(".tile")].map((tile) => tileParts(tile).name);
}

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("typing on a list", () => {
  it("starts the filter in the field of the title bar and keeps only the matching tiles", async () => {
    const pane = await overview();
    expect(field().value).toBe("");

    type("api");

    expect(field().value).toBe("api");
    expect(document.activeElement).toBe(field());
    expect(names(pane)).toEqual(["api", "api"]);
  });

  it("starts it from a button of the list that has the focus", async () => {
    const pane = await overview();
    pane.querySelector<HTMLElement>(".tile-select")?.focus();

    type("cron");

    expect(field().value).toBe("cron");
    expect(names(pane)).toEqual(["cron"]);
  });

  it("leaves a space, and a letter with a modifier, to what has the focus", async () => {
    const pane = await overview();

    expect(press(" ")).toBe(true);
    expect(fireEvent.keyDown(document.body, { key: "r", metaKey: true })).toBe(true);
    expect(fireEvent.keyDown(document.body, { key: "r", ctrlKey: true })).toBe(true);
    expect(fireEvent.keyDown(document.body, { key: "r", altKey: true })).toBe(true);
    expect(press("Enter")).toBe(true);

    expect(field().value).toBe("");
    expect(names(pane).length).toBeGreaterThan(2);
  });

  it("leaves the letters of the sidebar and of the drawer alone", async () => {
    await overview();
    const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
    const drawer = screen.getByRole("region", { name: "Output" });

    within(sidebar)
      .getByRole("button", { name: /^Overview/ })
      .focus();
    expect(press("a")).toBe(true);
    within(drawer).getByRole("button", { name: "Show Output" }).focus();
    expect(press("a")).toBe(true);
    // WebKit gives a clicked drawer no focus, so the press is what tells that the keys are for it.
    (document.activeElement as HTMLElement).blur();
    fireEvent.mouseDown(drawer);
    expect(press("a")).toBe(true);
    expect(field().value).toBe("");

    fireEvent.mouseDown(screen.getByRole("main"));
    type("a");
    expect(field().value).toBe("a");
  });

  it("leaves the letters typed in the field to the field", async () => {
    await overview();
    field().focus();

    expect(press("a")).toBe(true);
    // And those of any other field of the center, which the window must not take.
    const other = screen.getByRole("main").appendChild(document.createElement("input"));
    other.focus();
    expect(press("a")).toBe(true);
    other.remove();
  });

  it("has no filter on a screen that lists nothing", async () => {
    await overview();
    fireEvent.click(screen.getByRole("button", { name: /^Settings/ }));

    expect(press("a")).toBe(true);
    expect(screen.queryByRole("textbox", { name: "Filter this screen" })).toBeNull();
  });

  it("has no filter on the Overview of a Daemon that knows nothing", async () => {
    await overview(answered({ response: "status", repositories: [], jobs_outside_repositories: [] }));

    expect(press("a")).toBe(true);
    expect(screen.queryByRole("textbox", { name: "Filter this screen" })).toBeNull();
  });

  it("starts from nothing on another screen", async () => {
    await overview();
    type("api");

    openWorktree("web-login");

    expect(field().value).toBe("");
  });

  it("is over when the sidebar is asked for the screen it is on", async () => {
    await overview();
    type("api");
    const sidebar = screen.getByRole("navigation", { name: "Worktrees" });

    fireEvent.click(within(sidebar).getByRole("button", { name: /^Overview/ }));

    expect(field().value).toBe("");
  });

  it("is over when its Worktree is no longer reported", async () => {
    await overview();
    openWorktree("web-login");
    type("api");
    const without = structuredClone(tiles);
    if (without.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    for (const repository of without.repositories) {
      repository.worktrees = repository.worktrees.filter((one) => one.path !== "/p/work/acme/web-login");
    }

    await act(async () => {
      await emit("daemon-update", answered(without));
    });

    expect(screen.getByRole("region", { name: "Overview" })).not.toBeNull();
    expect(field().value).toBe("");
  });
});

describe("what the filter matches", () => {
  it("finds a name written in capitals from small letters", async () => {
    const shouted = structuredClone(tiles);
    if (shouted.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    shouted.jobs_outside_repositories[0]!.command = "make README";
    const pane = await overview(answered(shouted));

    type("readme");

    expect(names(pane)).toEqual(["make README"]);
  });

  it.each([
    ["the name, in either case", "CRO", ["cron"]],
    ["the folder of the Worktree", "login", ["api", "bun run build"]],
    ["a port", "18760", ["site"]],
    ["a port written with its colon", ":3000", ["node server.js"]],
    ["the command of a Job outside any Repository", "make", ["make watch"]],
  ])("%s", async (_, typed, kept) => {
    const pane = await overview();

    type(typed);

    expect(names(pane)).toEqual(kept);
  });

  it.each([
    ["the kind Compose", "compose"],
    ["the kind Foreign process", "foreign"],
    ["a state word", "healthy"],
    ["a Job id", "a1b2c3d4"],
    ["the branch of a Worktree", "feature"],
    ["the path above a Worktree", "acme"],
  ])("never %s", async (_, typed) => {
    const pane = await overview();

    type(typed);

    expect(names(pane)).toEqual([]);
  });
});

/** `api` of `web-login` ended with code 1. */
const API_FAILURE: NeedsYou = {
  kind: "service",
  worktree: "/p/work/acme/web-login",
  service: "api",
  started_at: 1793820682000,
  end: { kind: "exited", code: 1 },
};

const FOREIGN: NeedsYou = {
  kind: "foreign",
  worktree: "/p/work/acme/web",
  process: { kind: "process", pid: 4242, command: "node server.js", ports: [3000] },
};

/** The `bun run build` Job of `web-login`, ended in a failure. */
const BUILD_FAILURE: NeedsYou = {
  kind: "job",
  worktree: "/p/work/acme/web-login",
  id: "e5f6a7b8",
  command: "bun run build",
  end: { kind: "exited", code: 2 },
};

/** The names of the lines of Needs you, Seen ones included, in order. */
function lines(pane: HTMLElement): (string | null)[] {
  const needs = within(pane).queryByRole("region", { name: "Needs you" });
  return [...(needs?.querySelectorAll(".item-name") ?? [])].map((name) => name.textContent);
}

describe("the lines of Needs you while a filter is on", () => {
  const needing = (): Promise<HTMLElement> =>
    overview(answered(tiles, [API_FAILURE, BUILD_FAILURE, FOREIGN]));

  it.each([
    ["by name", "server", ["node server.js"]],
    ["by the folder of the Worktree", "login", ["api", "bun run build"]],
    ["by the port of its Service", "18742", ["api"]],
    ["by the port of its Foreign process", "3000", ["node server.js"]],
  ])("are kept %s, and counted as the lines shown", async (_, typed, kept) => {
    const pane = await needing();

    type(typed);

    expect(lines(pane)).toEqual(kept);
    const needs = within(pane).getByRole("region", { name: "Needs you" });
    expect(needs.querySelector(".needs-count")?.textContent).toBe(String(kept.length));
    expect(needs.querySelector(".needs-count")?.getAttribute("title")).toBe(
      `${String(kept.length)} of 3 items that need you`,
    );
  });

  it("leave the whole section out when none matches", async () => {
    const pane = await needing();

    type("cron");

    expect(within(pane).queryByRole("region", { name: "Needs you" })).toBeNull();
    expect(names(pane)).toEqual(["cron"]);
  });

  it("keep the Seen ones that match, under their separator and out of the count", async () => {
    const seen = [
      {
        kind: "service" as const,
        worktree: "/p/work/acme/web-login",
        service: "api",
        started_at: 1793820682000,
      },
    ];
    const pane = await overview({ ...answered(tiles, [FOREIGN]), seen });
    expect(lines(pane)).toEqual(["node server.js", "api"]);

    type("api");

    expect(lines(pane)).toEqual(["api"]);
    const needs = within(pane).getByRole("region", { name: "Needs you" });
    // The counted list is left out rather than drawn empty.
    expect(within(needs).getAllByRole("list")).toEqual([within(needs).getByRole("list", { name: "Seen" })]);
    expect(needs.querySelector(".needs-count")).toBeNull();
    expect(needs.textContent).not.toContain("Nothing needs you");
  });

  it("leave the Seen ones that do not match out, with their separator", async () => {
    const seen = [
      {
        kind: "service" as const,
        worktree: "/p/work/acme/web-login",
        service: "api",
        started_at: 1793820682000,
      },
    ];
    const pane = await overview({ ...answered(tiles, [FOREIGN]), seen });

    type("server");

    expect(lines(pane)).toEqual(["node server.js"]);
    expect(within(pane).queryByRole("list", { name: "Seen" })).toBeNull();
  });

  it("keep the count and the words of the sidebar, which lists the Worktrees and not the screen", async () => {
    await needing();
    const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
    const before = sidebar.textContent;

    type("zzz");

    expect(sidebar.textContent).toBe(before);
  });
});

/** Opens the screen of the Worktree in the folder `folder` from the sidebar. */
function openWorktree(folder: string): HTMLElement {
  const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
  // The tooltip holds one name by line, which Testing Library reads as one line.
  fireEvent.click(within(sidebar).getByTitle(new RegExp(`Folder: ${folder} Slug`)));
  return screen.getByRole("main");
}

/** The header of each section of items, as its title and what it says about them. The checks are no items. */
function headings(pane: HTMLElement): string[] {
  return [...pane.querySelectorAll(".section")]
    .map((section) =>
      [".section-title", ".section-meta"].map(
        (part) => section.querySelector(`.section-head ${part}`)?.textContent,
      ),
    )
    .filter(([title]) => title !== "Checks")
    .map((header) => header.join(": "));
}

/** The answer with a second Job in `web` and a second one outside any Repository, in the directory of the first. */
function withMoreJobs(): Response {
  const copy = structuredClone(tiles);
  if (copy.response !== "status") {
    throw new Error("the recorded answer is a status");
  }
  const web = copy.repositories[0]!.worktrees[0]!;
  web.jobs.push({ ...web.jobs[0]!, id: "b2b2b2b2", command: "bun run seed" });
  const outside = copy.jobs_outside_repositories;
  outside.push({ ...outside[0]!, id: "d4d4d4d4", command: "serve -p 9000" });
  return copy;
}

describe("the screen of a Worktree while a filter is on", () => {
  it("keeps the matching rows, and each title says how many of its list match", async () => {
    await overview();
    const center = openWorktree("web");
    expect(headings(center)).toEqual([
      "Foreign processes: Procly never stops a process it did not start",
      "Services: 4, Compose services included",
      "Jobs: 1",
    ]);

    type("er");

    expect(names(center)).toEqual(["node server.js", "worker"]);
    expect(headings(center)).toEqual(["Foreign processes: 1 of 1", "Services: 1 of 4"]);
  });

  it("keeps a Compose service by its port, among the Services", async () => {
    await overview();
    const center = openWorktree("web");

    type("24050");

    expect(names(center)).toEqual(["db"]);
    expect(headings(center)).toEqual(["Services: 1 of 4"]);
  });

  it("keeps a Job by its command", async () => {
    await overview();
    const center = openWorktree("web");

    type("watch");

    expect(names(center)).toEqual(["bun test --watch"]);
    expect(headings(center)).toEqual(["Jobs: 1 of 1"]);
  });

  it("keeps of several Jobs those that match only", async () => {
    await overview(answered(withMoreJobs()));
    const center = openWorktree("web");

    type("seed");

    expect(names(center)).toEqual(["bun run seed"]);
    expect(headings(center)).toEqual(["Jobs: 1 of 2"]);
  });

  it("offers no filter where nothing runs", async () => {
    await overview();
    openWorktree("infra");

    expect(press("a")).toBe(true);
    expect(screen.queryByRole("textbox", { name: "Filter this screen" })).toBeNull();
  });

  it("says when nothing matches", async () => {
    await overview();
    const center = openWorktree("web");

    type("zzz");

    expect(names(center)).toEqual([]);
    expect(headings(center)).toEqual([]);
    expect(center.textContent).toContain('Nothing on this screen matches "zzz".');
    expect(center.textContent).not.toContain("Nothing runs in this Worktree.");
  });
});

describe("a Worktree where everything ended and left while a filter was on", () => {
  it("says that nothing runs, not that nothing matches", async () => {
    await overview();
    const center = openWorktree("web-login");
    type("api");
    const emptied = structuredClone(tiles);
    if (emptied.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const worktree = emptied.repositories[0]!.worktrees[1]!;
    worktree.services = [];
    worktree.jobs = [];

    await act(async () => {
      await emit("daemon-update", answered(emptied));
    });

    expect(center.textContent).toContain("Nothing runs in this Worktree.");
    expect(center.textContent).not.toContain("Nothing on this screen matches");
  });
});

describe("the screen of the Jobs outside any Repository while a filter is on", () => {
  async function outside(): Promise<HTMLElement> {
    await overview();
    fireEvent.click(screen.getByRole("button", { name: "1 Job" }));
    return screen.getByRole("main");
  }

  it("keeps the matching Jobs, and its title says how many match", async () => {
    const center = await outside();

    type("make");

    expect(names(center)).toEqual(["make watch"]);
    expect(headings(center)).toEqual(["Jobs: 1 of 1"]);
  });

  it("keeps of the Jobs of a directory those that match only", async () => {
    await overview(answered(withMoreJobs()));
    fireEvent.click(screen.getByRole("button", { name: "2 Jobs" }));
    const center = screen.getByRole("main");

    type("serve");

    expect(names(center)).toEqual(["serve -p 9000"]);
    expect(headings(center)).toEqual(["Jobs: 1 of 2"]);
  });

  it("says when nothing matches", async () => {
    const center = await outside();

    type("zzz");

    expect(names(center)).toEqual([]);
    expect(center.textContent).toContain('Nothing on this screen matches "zzz".');
  });
});

/** The picked tile or row of the screen. */
function picked(): HTMLElement | null {
  return screen.getByRole("main").querySelector('[aria-pressed="true"]');
}

describe("Escape while a filter is on", () => {
  it("clears it and gives the focus back to where the typing started", async () => {
    const pane = await overview();
    const all = names(pane);
    const tile = pane.querySelector<HTMLElement>(".tile-select")!;
    tile.focus();
    type("api");

    expect(press("Escape")).toBe(false);

    expect(field().value).toBe("");
    expect(names(pane)).toEqual(all);
    expect(document.activeElement?.textContent).toBe(tile.textContent);
  });

  it("gives the focus to the picked tile when nothing had it, the filter having hidden it or not", async () => {
    const pane = await overview();
    const tile = pane.querySelector<HTMLElement>(".tile-select")!;
    fireEvent.click(tile);
    type("zzz");

    press("Escape");

    expect(document.activeElement).toBe(picked());
  });

  it("leaves the field when nothing had the focus and nothing is picked", async () => {
    await overview();
    type("api");

    press("Escape");

    expect(document.activeElement).toBe(document.body);
  });

  it("clears it when nothing has the focus, and leaves it so", async () => {
    const pane = await overview();
    fireEvent.click(pane.querySelector<HTMLElement>(".tile-select")!);
    type("api");
    field().blur();

    expect(press("Escape")).toBe(false);

    expect(field().value).toBe("");
    expect(document.activeElement).toBe(document.body);
  });

  it("then leaves the empty field, and is nobody's once the filter is off", async () => {
    const pane = await overview();
    const tile = pane.querySelector<HTMLElement>(".tile-select")!;
    tile.focus();
    field().focus();

    press("Escape");

    expect(document.activeElement).toBe(tile);
    expect(press("Escape")).toBe(true);
  });

  it("clears it from the sidebar and from the drawer, whose focus it leaves where it is", async () => {
    await overview();
    type("api");
    const drawer = screen.getByRole("region", { name: "Output" });
    fireEvent.click(within(drawer).getByRole("button", { name: "Show Output" }));
    const hide = within(drawer).getByRole("button", { name: "Hide Output" });
    hide.focus();

    expect(press("Escape")).toBe(false);

    expect(field().value).toBe("");
    expect(document.activeElement).toBe(hide);
    // Escape clears the filter before anything else on the screen: the drawer stays open.
    expect(within(drawer).queryByRole("button", { name: "Hide Output" })).not.toBeNull();
  });

  it("clears it before the field of Find does anything, which keeps the focus", async () => {
    const pane = await overview();
    type("api");
    fireEvent.click(pane.querySelector<HTMLElement>(".tile-select")!);
    const drawer = screen.getByRole("region", { name: "Output" });
    fireEvent.click(within(drawer).getByRole("button", { name: "Show Output" }));
    fireEvent.click(within(drawer).getByRole("button", { name: "Find" }));
    const find = within(drawer).getByRole("searchbox", { name: "Find in output" });
    find.focus();

    expect(press("Escape")).toBe(false);

    expect(field().value).toBe("");
    expect(document.activeElement).toBe(find);
  });

  it("is the sheet's while one is open over the screen, and the filter stays", async () => {
    await overview();
    const center = openWorktree("web-login");
    type("api");
    fireEvent.click(within(center).getByRole("button", { name: "Release…" }));
    const sheet = await screen.findByRole("dialog");
    within(sheet).getByRole("button", { name: "Cancel" }).focus();

    expect(press("a")).toBe(true);
    press("Escape");

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(field().value).toBe("api");
    press("Escape");
    expect(field().value).toBe("");
  });

  it("stays the sheet's when the webview has drawn the screen without it before the key bubbles", async () => {
    await overview();
    const center = openWorktree("web-login");
    type("api");
    fireEvent.click(within(center).getByRole("button", { name: "Release…" }));
    const sheet = await screen.findByRole("dialog");
    // What a webview does between 2 listeners of a key: the sheet is no longer a dialog of the page.
    sheet.addEventListener("keydown", () => {
      sheet.removeAttribute("role");
    });

    fireEvent.keyDown(sheet, { key: "Escape" });

    expect(field().value).toBe("api");
  });
});

describe("the counts of the Overview, which the title line may cut", () => {
  it("can be read whole in their tooltip", async () => {
    const pane = await overview();

    const counts = pane.querySelector(".overview-summary")!;

    expect(counts.getAttribute("title")).toBe(counts.textContent);
    expect(counts.textContent).toContain("Services");
  });
});

describe("the filter field", () => {
  it.each([
    ["the Overview", null, ["title-block", "title-end"]],
    ["a Worktree", "web", ["title-block", "title-actions", "title-end"]],
  ])("stands on the title line of %s, in a group with its controls", async (_, folder, parts) => {
    await overview();
    if (folder !== null) {
      openWorktree(folder);
    }

    const bar = field().closest("header")!;

    // The stylesheet shares the line between these, and sends the field down with the controls, on a line it knows
    // to hold a filter.
    expect(bar.classList.contains("filterable")).toBe(true);
    expect([...bar.children].map((part) => part.className)).toEqual(parts);
    expect([...bar.lastElementChild!.children].map((part) => part.className)).toEqual([
      "filter-field",
      "title-controls",
    ]);
  });

  it("clears with its button, and keeps the focus", async () => {
    const pane = await overview();
    const all = names(pane);
    expect(screen.queryByRole("button", { name: "Clear the filter" })).toBeNull();
    type("api");

    fireEvent.click(screen.getByRole("button", { name: "Clear the filter" }));

    expect(field().value).toBe("");
    expect(names(pane)).toEqual(all);
    expect(document.activeElement).toBe(field());
  });

  it("goes back to where the typing started even after its button was clicked", async () => {
    const pane = await overview();
    const tile = pane.querySelector<HTMLElement>(".tile-select")!;
    tile.focus();
    type("api");
    const clear = screen.getByRole("button", { name: "Clear the filter" });
    // A webview that focuses a clicked button.
    clear.focus();
    fireEvent.click(clear);
    type("api");

    press("Escape");

    expect(document.activeElement?.textContent).toBe(tile.textContent);
  });

  it("is not on while it holds spaces only", async () => {
    const pane = await overview();
    const all = names(pane);

    fireEvent.change(field(), { target: { value: "  " } });

    expect(names(pane)).toEqual(all);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("goes down to the list with the down arrow, on the first item shown", async () => {
    await overview();
    type("cron");

    expect(press("ArrowDown")).toBe(false);

    expect(document.activeElement).toBe(picked());
    expect(picked()?.textContent).toContain("cron");
  });

  it("goes down to the picked item while it is shown", async () => {
    const pane = await overview();
    const second = pane.querySelectorAll<HTMLElement>(".tile-select")[1]!;
    fireEvent.click(second);
    field().focus();

    press("ArrowDown");

    expect(document.activeElement).toBe(second);
  });
});

const bar = (): HTMLElement => screen.getByRole("contentinfo", { name: "Action bar" });

/** What the bar names Enter does, `null` when it names nothing: its other button opens the Actions panel. */
const primary = (): HTMLElement | null =>
  within(bar())
    .queryAllByRole("button")
    .find((button) => button.getAttribute("aria-keyshortcuts") === "Enter") ?? null;

/** Picks the tile `name` of the group `group`. */
function pick(pane: HTMLElement, group: string, name: string): void {
  const heading = [...pane.querySelectorAll(".tile-group-name")].find((one) => one.textContent === group);
  const tile = [...(heading?.closest(".tile-group")?.querySelectorAll<HTMLElement>(".tile") ?? [])].find(
    (one) => tileParts(one).name === name,
  );
  fireEvent.click(tile!.querySelector<HTMLElement>(".tile-select")!);
}

/** Every command the window sent that acts on something, and every text it copied. */
function recordEffects(update: Update): () => string[] {
  // What the window sends to read: the output of a Compose service is a snapshot, which it asks for.
  const reading = [
    "last_update",
    "follow_logs",
    "service_logs",
    "stop_follow",
    "refresh",
    "set_menu_context",
    "doctor",
  ];
  const copied: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        copied.push(`copy ${text}`);
        return Promise.resolve();
      },
    },
  });
  const sent = rust(update);
  return () => [...sent.filter((command) => ![...reading, "list_orphans"].includes(command)), ...copied];
}

/** The ways a selected item has a primary action, one by kind of item and of action. */
const ACTIONS = [
  {
    of: "a failed Service",
    needs: API_FAILURE,
    group: "web-login",
    name: "api",
    label: "Restart",
    effect: "restart_service",
    hiding: "cron",
    keeping: "18742",
  },
  {
    of: "a healthy Service that listens",
    needs: null,
    group: "web",
    name: "api",
    label: "Open localhost:18731",
    effect: "open_localhost",
    hiding: "18742",
    keeping: "18731",
  },
  {
    of: "a Service that never started",
    needs: null,
    group: "web",
    name: "cron",
    label: "Copy Up Command",
    effect: "copy (cd /p/work/acme/web && procly up cron)",
    hiding: "api",
    keeping: "cro",
  },
  {
    of: "a Compose service",
    needs: null,
    group: "web",
    name: "db",
    label: "Copy port 24050",
    effect: "copy 24050",
    hiding: "api",
    keeping: "24050",
  },
  {
    of: "a failed Job",
    needs: BUILD_FAILURE,
    group: "web-login",
    name: "bun run build",
    label: "Mark as Seen",
    effect: "mark_seen",
    hiding: "api",
    keeping: "build",
  },
  {
    of: "a failed Job outside any Repository",
    needs: {
      kind: "job" as const,
      worktree: null,
      id: "c0ffee01",
      command: "make watch",
      end: { kind: "exited" as const, code: 2 },
    },
    group: "Outside Repositories",
    name: "make watch",
    label: "Mark as Seen",
    effect: "mark_seen",
    hiding: "api",
    keeping: "make",
  },
  {
    of: "a Foreign process",
    needs: FOREIGN,
    group: "web",
    name: "node server.js",
    label: "Copy kill 4242",
    effect: "copy kill 4242",
    hiding: "api",
    keeping: "3000",
  },
];

describe("the Actions panel over a filtered screen", () => {
  const actions = (): void => {
    fireEvent.click(within(bar()).getByRole("button", { name: /^Actions/ }));
  };
  const search = (): HTMLInputElement =>
    screen.getByRole<HTMLInputElement>("combobox", { name: "Search for actions" });

  it("closes on the 1st Escape and keeps the filter, which the 2nd clears", async () => {
    await overview();
    type("api");
    actions();

    press("Escape");

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(field().value).toBe("api");

    press("Escape");

    expect(field().value).toBe("");
  });

  it("keeps what is typed while it is open away from the filter", async () => {
    await overview();
    type("api");
    actions();

    type("stop");

    expect(search().value).toBe("stop");
    expect(field().value).toBe("api");
    // Nor does a letter pressed with the focus on nothing go to the filter.
    search().blur();
    expect(press("a")).toBe(true);
    expect(field().value).toBe("api");
  });

  it("does not put the action of a hidden selection first, so that Enter runs nothing", async () => {
    const effects = recordEffects(answered(tiles, [API_FAILURE]));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    pick(pane, "web-login", "api");
    fireEvent.change(field(), { target: { value: "cron" } });
    actions();

    expect(screen.queryByRole("option", { selected: true })).toBeNull();
    press("Enter");
    await act(async () => undefined);
    expect(effects()).toEqual([]);

    // Once the screen draws the selection again, its action comes first.
    press("Escape");
    fireEvent.change(field(), { target: { value: "" } });
    actions();
    expect(screen.getByRole("option", { selected: true }).textContent).toMatch(/^Restart/);
  });
});

describe("a selection the filter hides", () => {
  /** Plays the Rust side, keeping each context the menu bar is told and each command that acts on something. */
  function record(update: Update): { told: MenuContext[]; effects: () => string[] } {
    const told: MenuContext[] = [];
    const sent: string[] = [];
    mockIPC(
      (command, args) => {
        sent.push(command);
        switch (command) {
          case "last_update":
            return update;
          case "follow_logs":
            return new Promise<void>(() => undefined);
          case "set_menu_context":
            told.push((args as { context: MenuContext }).context);
            return undefined;
          case "refresh":
          case "stop_follow":
            return undefined;
          default:
            return Promise.reject(new Error(`unexpected command ${command}`));
        }
      },
      { shouldMockEvents: true },
    );
    const reading = [
      "last_update",
      "follow_logs",
      "stop_follow",
      "refresh",
      "set_menu_context",
      "doctor",
      "list_orphans",
    ];
    return { told, effects: () => sent.filter((command) => !reading.includes(command)) };
  }

  const actions = (): void => {
    fireEvent.click(within(bar()).getByRole("button", { name: /^Actions/ }));
  };
  const filterBy = (value: string): void => {
    fireEvent.change(field(), { target: { value } });
  };

  async function onOverview(): Promise<HTMLElement> {
    render(<App store={createDaemonStore()} />);
    return await screen.findByRole("region", { name: "Overview" });
  }

  // The `api` of `web` runs, the one of `web-login` failed: a panel that only says "api" would name the wrong one.
  it.each([
    ["rest", "restart_service"],
    ["sto", "stop_service"],
  ])(
    "is acted on by nothing: typing %s in the Actions panel sends nothing until it shows",
    async (typed, sent) => {
      const { told, effects } = record(answered(tiles, [API_FAILURE]));
      const pane = await onOverview();
      const unpicked = told.at(-1);
      pick(pane, "web", "api");
      expect(told.at(-1)).toMatchObject({ restart: true, stop: true });

      filterBy("web-login");

      expect(told.at(-1)).toEqual(unpicked);
      expect(told.at(-1)).toMatchObject({ restart: false, stop: false });
      // Back once the screen draws it again.
      filterBy("");
      expect(told.at(-1)).toMatchObject({ restart: true, stop: true });

      filterBy("web-login");
      actions();
      type(typed);
      expect(screen.queryByRole("option", { name: /^(Restart|Stop)/ })).toBeNull();
      // What answers then is what would with nothing selected, a place to go to here.
      press("Enter");
      await act(async () => undefined);
      expect(effects()).toEqual([]);

      // The same keys do reach a command while the selection shows.
      fireEvent.click(screen.getByRole("button", { name: /^Overview/ }));
      pick(screen.getByRole("region", { name: "Overview" }), "web", "api");
      actions();
      type(typed);
      press("Enter");
      await act(async () => undefined);
      expect(effects()).toEqual([sent]);
    },
  );

  it("is not what a choice of the menu bar marks or opens", async () => {
    const { told, effects } = record(answered(tiles, [API_FAILURE]));
    const pane = await onOverview();
    const choose = async (choice: MenuChoice): Promise<void> => {
      await act(async () => {
        await emit(MENU_CHOICE, choice);
      });
    };
    const unpicked = told.at(-1);
    pick(pane, "web-login", "api");
    filterBy("cron");
    expect(told.at(-1)).toEqual(unpicked);

    await choose("mark-seen");
    await choose("open-in-editor");

    expect(effects()).toEqual([]);
    filterBy("");
    await choose("mark-seen");
    await choose("open-in-editor");
    expect(effects()).toEqual(["mark_seen", "open_worktree"]);
  });
});

describe("the primary action while a filter is on", () => {
  it.each(ACTIONS)(
    "of $of is neither named nor run while the filter hides it, and is back once it shows",
    async ({ needs, group, name, label, effect, hiding, keeping }) => {
      const effects = recordEffects(answered(tiles, needs === null ? [] : [needs]));
      render(<App store={createDaemonStore()} />);
      const pane = await screen.findByRole("region", { name: "Overview" });
      const unpicked = bar().textContent;
      pick(pane, group, name);
      expect(primary()?.textContent).toBe(`${label}↵`);

      fireEvent.change(field(), { target: { value: hiding } });

      expect(primary()).toBeNull();
      expect(bar().textContent).toBe(unpicked);
      expect(fireEvent.keyDown(document.body, { key: "Enter" })).toBe(true);
      expect(effects()).toEqual([]);
      // The selection is kept, and the drawer still tells about it.
      const drawer = screen.getByRole("region", { name: "Output" });
      const tab = within(drawer).getByRole("tab", { selected: true });
      expect(tab.querySelector(".drawer-tab-name")?.textContent).toBe(name);

      fireEvent.change(field(), { target: { value: keeping } });

      expect(primary()?.textContent).toBe(`${label}↵`);
      expect(fireEvent.keyDown(document.body, { key: "Enter" })).toBe(false);
      await act(async () => undefined);
      expect(effects()).toEqual([effect]);
    },
  );

  it.each([
    ["Compose service", "web", "mail", "24050", "Copy port 24051"],
    ["Foreign process", "web", "python -m http.server", "server.js", "Copy kill 5151"],
    ["Job", "web-login", "bun run lint", "build", "Mark as Seen"],
  ])("goes with the picked %s, though another of its kind shows", async (_, group, name, typed, label) => {
    const doubled = structuredClone(tiles);
    if (doubled.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const [web, login] = doubled.repositories[0]!.worktrees;
    web!.containers!.push({ service: "mail", project: "acme-web", compose: "mailpit", port: 24051 });
    web!.foreign!.push({ kind: "process", pid: 5151, command: "python -m http.server", ports: [8000] });
    login!.jobs.push({ ...login!.jobs[0]!, id: "c3c3c3c3", command: "bun run lint" });
    const linted: NeedsYou = { ...BUILD_FAILURE, id: "c3c3c3c3", command: "bun run lint" };
    const pane = await overview(answered(doubled, [BUILD_FAILURE, linted]));
    pick(pane, group, name);
    expect(primary()?.textContent).toBe(`${label}↵`);

    fireEvent.change(field(), { target: { value: typed } });

    expect(primary()).toBeNull();
  });

  it("is back once the filter is cleared", async () => {
    const effects = recordEffects(answered(tiles, [API_FAILURE]));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    pick(pane, "web-login", "api");
    type("cron");
    expect(primary()).toBeNull();

    press("Escape");

    expect(primary()?.textContent).toBe("Restart↵");
    expect(effects()).toEqual([]);
  });

  it("leaves the follow of the hidden item running", async () => {
    const sent = rust(answered(tiles, [API_FAILURE]));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    pick(pane, "web-login", "api");
    await act(async () => undefined);
    const followed = (): string[] =>
      sent.filter((command) => command.endsWith("follow_logs") || command === "stop_follow");
    const before = followed();
    expect(before).toContain("follow_logs");

    fireEvent.change(field(), { target: { value: "cron" } });
    await act(async () => undefined);

    expect(followed()).toEqual(before);
  });

  it("stays on a Worktree screen for a row that shows, and goes for one the filter hides", async () => {
    await overview(answered(tiles, [API_FAILURE]));
    const center = openWorktree("web-login");
    fireEvent.click(center.querySelector<HTMLElement>(".tile-select")!);
    expect(primary()?.textContent).toBe("Restart↵");

    fireEvent.change(field(), { target: { value: "build" } });
    expect(primary()).toBeNull();

    fireEvent.change(field(), { target: { value: "api" } });
    expect(primary()?.textContent).toBe("Restart↵");
  });
});

/** The header of the group of tiles of a Worktree, as its texts. */
function header(pane: HTMLElement, name: string): (string | null)[] | undefined {
  const heading = [...pane.querySelectorAll(".tile-group-name")].find((one) => one.textContent === name);
  return heading === undefined
    ? undefined
    : [...(heading.parentElement?.children ?? [])].map((child) => child.textContent);
}

describe("the group headers while a filter is on", () => {
  it("say how many of the group match, and go back to what it holds once it is off", async () => {
    const pane = await overview();
    const before = header(pane, "web");

    type("work");

    expect(header(pane, "web")).toContain("1 of 6");
    expect(header(pane, "web-login")).toBeUndefined();
    fireEvent.change(field(), { target: { value: "" } });
    expect(header(pane, "web")).toEqual(before);
  });

  it("count the Jobs outside any Repository too", async () => {
    const pane = await overview();

    type("make");

    expect(header(pane, "Outside Repositories")).toEqual(["Outside Repositories", "1 of 1"]);
  });

  it("are preceded by how many items match on the screen", async () => {
    await overview();

    type("api");

    expect(screen.getByRole("status").textContent).toBe('2 matching "api"');
  });

  it("give way to a line that says nothing matches, with a button that clears the filter", async () => {
    const pane = await overview();
    const all = names(pane);

    type("zzz");

    expect(screen.getByRole("status").textContent).toContain('Nothing on this screen matches "zzz".');
    expect(within(pane).queryByRole("region", { name: "Needs you" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^Clear filter/ }));
    expect(field().value).toBe("");
    expect(names(pane)).toEqual(all);
  });
});
