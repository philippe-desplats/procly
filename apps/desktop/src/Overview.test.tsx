import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type FailureKey, type NeedsYou, type Update } from "./daemon";
import recorded from "./fixtures/status-tiles.json";
import type { Response } from "./protocol/Response";
import { tileParts } from "./test-rows";

/**
 * A `Status` answer with every kind of item the Overview draws: Process services healthy, restarting, never started
 * and failed, an Isolated Compose service, Jobs, one of them outside any Repository, and a Foreign process.
 */
const tiles = recorded as Response;

/** When the poller read the answer. */
const AT = Date.UTC(2026, 10, 5, 19, 35, 0);

function answered(
  response: Response,
  attention: { needsYou?: NeedsYou[]; seen?: FailureKey[] } = {},
): Update {
  return { at_ms: AT, response, needs_you: attention.needsYou ?? [], seen: attention.seen ?? [] };
}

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

/** Plays the Rust side, keeping every command the window sends with its arguments. */
function rust(update: Update): [command: string, args: unknown][] {
  const sent: [string, unknown][] = [];
  mockIPC(
    (command, args) => {
      sent.push([command, args]);
      switch (command) {
        case "last_update":
          return update;
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "restart_service":
          return { response: "up", service: "api", outcome: "started", port: 18742 };
        case "refresh":
        case "stop_follow":
        case "mark_seen":
        case "mark_unseen":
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

afterEach(() => {
  cleanup();
  clearMocks();
});

const API_KEY: FailureKey = {
  kind: "service",
  worktree: "/p/work/acme/web-login",
  service: "api",
  started_at: 1793820682000,
};

const BUILD_FAILURE: NeedsYou = {
  kind: "job",
  worktree: "/p/work/acme/web-login",
  id: "e5f6a7b8",
  command: "bun run build",
  end: { kind: "exited", code: 2 },
};

/** The answer with the ended `bun run build` Job ended in a failure. */
function withFailedBuild(): Response {
  const copy = structuredClone(tiles);
  if (copy.response !== "status") {
    throw new Error("the recorded answer is a status");
  }
  const job = copy.repositories[0]?.worktrees[1]?.jobs[0];
  if (job === undefined || job.state !== "ended") {
    throw new Error("the recorded answer holds the ended Job");
  }
  job.end = { kind: "exited", code: 2 };
  return copy;
}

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

function needsYouOf(pane: HTMLElement): HTMLElement {
  return within(pane).getByRole("region", { name: "Needs you" });
}

/** The line of Needs you that says `text`. */
function lineOf(needs: HTMLElement, text: string): HTMLElement {
  const found = within(needs)
    .getAllByRole("listitem")
    .find((line) => line.querySelector(".item-name")?.textContent === text);
  if (found === undefined) {
    throw new Error(`no line of Needs you for ${text}`);
  }
  return found;
}

/** The names of the actions a line offers, without the button that picks it and its port pills. */
function actionsOf(line: HTMLElement): string[] {
  return [...line.querySelectorAll(".needs-actions button")].map((button) => button.textContent ?? "");
}

describe("Needs you on the Overview", () => {
  const NOTHING = "Nothing needs you. Everything is running or ended on its own.";

  it("opens the center, and says so when nothing needs the developer", async () => {
    const pane = await overview();

    const needs = needsYouOf(pane);
    expect(within(needs).getByText(NOTHING)).toBeInTheDocument();
    expect(within(pane).getAllByRole("region")[0]).toBe(needs);
  });

  it("offers on each line the actions of its item", async () => {
    const pane = await overview(
      answered(withFailedBuild(), { needsYou: [API_FAILURE, BUILD_FAILURE, FOREIGN] }),
    );

    const needs = needsYouOf(pane);
    expect(within(needs).queryByText(NOTHING)).not.toBeInTheDocument();
    expect(actionsOf(lineOf(needs, "api"))).toEqual(["Restart", "Show output", "Mark as Seen"]);
    expect(actionsOf(lineOf(needs, "bun run build"))).toEqual(["Show output", "Mark as Seen"]);
    expect(actionsOf(lineOf(needs, "node server.js"))).toEqual(["Copy kill 4242"]);
  });

  it("offers no Restart on the line of a Service the Daemon holds no environment for", async () => {
    const answer = structuredClone(tiles);
    if (answer.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const api = answer.repositories[0]?.worktrees[1]?.services[0];
    if (api === undefined) {
      throw new Error("the recorded answer holds api");
    }
    api.restartable = false;

    const pane = await overview(answered(answer, { needsYou: [API_FAILURE] }));

    expect(actionsOf(lineOf(needsYouOf(pane), "api"))).toEqual(["Show output", "Mark as Seen"]);
  });

  it("counts its lines, the count in the number of the sidebar", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE, FOREIGN], seen: [] }));

    const needs = needsYouOf(pane);
    expect(within(needs).getByTitle("2 items need you")).toHaveTextContent(/^2$/);
    expect(within(needs).getAllByRole("listitem")).toHaveLength(2);
    expect(within(needs).getByRole("heading")).toHaveTextContent(/^Needs you$/);
  });

  it("restarts the Service of its line, then asks the poller for a tick", async () => {
    const sent = rust(answered(tiles, { needsYou: [API_FAILURE] }));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });

    fireEvent.click(within(needsYouOf(pane)).getByRole("button", { name: "Restart api" }));

    await waitFor(() => {
      expect(sent.map(([command]) => command)).toContain("refresh");
    });
    expect(sent).toContainEqual(["restart_service", { service: "api", cwd: "/p/work/acme/web-login" }]);
  });

  it("holds the Restart of a line while it is under way", async () => {
    mockIPC(
      (command) => {
        if (command === "last_update") {
          return answered(tiles, { needsYou: [API_FAILURE] });
        }
        if (command === "restart_service") {
          return new Promise<void>(() => undefined);
        }
        return Promise.reject(new Error(`unexpected command ${command}`));
      },
      { shouldMockEvents: true },
    );
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    const button = within(needsYouOf(pane)).getByRole("button", { name: "Restart api" });

    fireEvent.click(button);

    expect(button).toBeDisabled();
  });

  it("says on the line why the Daemon refused a Restart", async () => {
    mockIPC(
      (command) => {
        if (command === "last_update") {
          return answered(tiles, { needsYou: [API_FAILURE] });
        }
        if (command === "restart_service") {
          return { response: "error", message: "api cannot start" };
        }
        if (command === "refresh" || command === "set_menu_context") {
          return undefined;
        }
        return Promise.reject(new Error(`unexpected command ${command}`));
      },
      { shouldMockEvents: true },
    );
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    const line = lineOf(needsYouOf(pane), "api");

    fireEvent.click(within(line).getByRole("button", { name: "Restart api" }));

    expect(await within(line).findByRole("alert")).toHaveTextContent("api cannot start");
  });

  it("opens the drawer on the item of its line with Show output", async () => {
    const pane = await overview(answered(tiles, { seen: [API_KEY] }));
    const drawer = screen.getByRole("region", { name: "Output" });
    expect(within(drawer).getByRole("button", { name: "Show Output" })).toBeInTheDocument();

    fireEvent.click(within(needsYouOf(pane)).getByRole("button", { name: "Show output, api" }));

    expect(within(drawer).getByRole("button", { name: "Hide Output" })).toBeInTheDocument();
    expect(within(drawer).getByRole("heading", { name: "api" })).toBeInTheDocument();
  });

  it("marks the failure of its line as Seen", async () => {
    const sent = rust(answered(tiles, { needsYou: [API_FAILURE] }));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });

    fireEvent.click(within(needsYouOf(pane)).getByRole("button", { name: "Mark as Seen, api" }));

    expect(sent).toContainEqual(["mark_seen", { key: API_KEY }]);
  });

  it("copies the kill command of a Foreign process", async () => {
    const written = clipboard();
    const pane = await overview(answered(tiles, { needsYou: [FOREIGN] }));

    fireEvent.click(within(needsYouOf(pane)).getByRole("button", { name: "Copy kill 4242" }));

    expect(written).toEqual(["kill 4242"]);
  });

  it("lists the Seen failures under a separator, out of the count, with Mark as Unseen", async () => {
    const sent = rust(answered(withFailedBuild(), { needsYou: [FOREIGN], seen: [API_KEY] }));
    render(<App store={createDaemonStore()} />);
    const pane = await screen.findByRole("region", { name: "Overview" });
    const needs = needsYouOf(pane);

    const seen = within(needs).getByRole("list", { name: "Seen" });
    const line = within(seen).getByRole("listitem");
    expect(line).toHaveTextContent("api");
    expect(line).toHaveTextContent("exited 1, seen");
    expect(actionsOf(line)).toEqual(["Restart", "Show output", "Mark as Unseen"]);
    expect(within(needs).getByTitle("1 item needs you")).toHaveTextContent(/^1$/);
    expect(within(needs).queryByText(NOTHING)).not.toBeInTheDocument();

    fireEvent.click(within(line).getByRole("button", { name: "Mark as Unseen, api" }));
    expect(sent).toContainEqual(["mark_unseen", { key: API_KEY }]);
  });

  it("lists a Seen Job under the separator too, and says nothing needs the developer above it", async () => {
    const pane = await overview(answered(withFailedBuild(), { seen: [{ kind: "job", id: "e5f6a7b8" }] }));

    const needs = needsYouOf(pane);
    const line = within(within(needs).getByRole("list", { name: "Seen" })).getByRole("listitem");
    expect(line).toHaveTextContent("bun run build");
    expect(line).toHaveTextContent("exited 2, seen");
    expect(within(needs).getByText(NOTHING)).toBeInTheDocument();
    expect(within(needs).queryByTitle(/need(s)? you$/)).not.toBeInTheDocument();
  });

  it("lists a Seen Job outside any Repository, saying so", async () => {
    const ended = structuredClone(tiles);
    if (ended.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const outside = ended.jobs_outside_repositories[0];
    if (outside === undefined) {
      throw new Error("the recorded answer holds a Job outside any Repository");
    }
    Object.assign(outside, { state: "ended", end: { kind: "exited", code: 3 } });

    const pane = await overview(answered(ended, { seen: [{ kind: "job", id: "c0ffee01" }] }));

    const line = within(within(needsYouOf(pane)).getByRole("list", { name: "Seen" })).getByRole("listitem");
    expect(line).toHaveTextContent("make watch");
    expect(line).toHaveTextContent("outside Repositories");
  });

  it("draws no separator while nothing is Seen", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE] }));

    expect(within(needsYouOf(pane)).queryByRole("list", { name: "Seen" })).not.toBeInTheDocument();
  });
});

/** The headings of the groups of tiles, in the order they are drawn. */
function groupNames(pane: HTMLElement): string[] {
  return [...pane.querySelectorAll(".tile-group h3")].map((heading) => heading.textContent ?? "");
}

function group(pane: HTMLElement, name: string): HTMLElement {
  const found = [...pane.querySelectorAll<HTMLElement>(".tile-group")].find(
    (candidate) => candidate.querySelector("h3")?.textContent === name,
  );
  if (found === undefined) {
    throw new Error(`no group of tiles for ${name}`);
  }
  return found;
}

function tilesOf(pane: HTMLElement, name: string) {
  return [...group(pane, name).querySelectorAll<HTMLElement>(".tile")].map(tileParts);
}

describe("the tiles of the Overview", () => {
  it("group every item by Worktree, then the Jobs outside any Repository", async () => {
    const pane = await overview();

    expect(groupNames(pane)).toEqual(["web", "web-login", "web-old", "Outside Repositories"]);
    expect(tilesOf(pane, "web").map((tile) => tile.name)).toEqual([
      "api",
      "worker",
      "cron",
      "db",
      "bun test --watch",
      "node server.js",
    ]);
    expect(tilesOf(pane, "web-login").map((tile) => tile.name)).toEqual(["api", "bun run build"]);
    expect(tilesOf(pane, "Outside Repositories").map((tile) => tile.name)).toEqual(["make watch"]);
  });

  it("show the glyph, the name, the kind and the word of the state, the port, and the facts the answer holds", async () => {
    const pane = await overview();

    expect(tilesOf(pane, "web")).toEqual([
      {
        glyph: "healthy",
        name: "api",
        kind: "Process · healthy",
        meta: "up 2 h",
        fact: "started 17:35",
        ports: ["18731"],
      },
      {
        glyph: "busy",
        name: "worker",
        kind: "Process · restarting",
        meta: "started 19:31",
        fact: "",
        ports: [],
      },
      {
        glyph: "ended",
        name: "cron",
        kind: "Process · stopped",
        meta: "never started",
        fact: "",
        ports: ["18733"],
      },
      {
        glyph: "healthy",
        name: "db",
        kind: "Compose · Isolated · running",
        meta: "",
        fact: "Lease 24050",
        ports: ["24050"],
      },
      {
        glyph: "job",
        name: "bun test --watch",
        kind: "Job · running",
        meta: "",
        fact: "a1b2c3d4",
        ports: [],
      },
      {
        glyph: "foreign",
        name: "node server.js",
        kind: "Foreign process",
        meta: "",
        fact: "pid 4242",
        ports: ["3000"],
      },
    ]);
  });

  it("name a failed Service's Lease and when it started, never when it ended", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE] }));

    expect(tilesOf(pane, "web-login")[0]).toEqual({
      glyph: "failure",
      name: "api",
      kind: "Process · exited 1",
      meta: "4 Nov 19:31",
      fact: "Lease 18742",
      ports: ["18742"],
    });
  });

  it("name no Lease for a Service that ended in a routine way", async () => {
    const pane = await overview();

    expect(tilesOf(pane, "web-old")).toEqual([
      {
        glyph: "ended",
        name: "site",
        kind: "Process · stopped",
        meta: "started 19:30",
        fact: "",
        ports: ["18760"],
      },
    ]);
  });

  it("give a Job outside any Repository its directory beside its id", async () => {
    const pane = await overview();

    expect(tilesOf(pane, "Outside Repositories")[0]).toMatchObject({
      meta: "/p/tmp/scratch",
      fact: "c0ffee01",
    });
  });

  it("put the Worktrees that need the developer first, and keep the order of the others", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE] }));

    expect(groupNames(pane)).toEqual(["web-login", "web", "web-old", "Outside Repositories"]);
  });

  it("head each group with its folder, branch and place among the Worktrees", async () => {
    const pane = await overview();

    const header = (name: string): string => group(pane, name).querySelector("header")?.textContent ?? "";
    expect(header("web")).toBe("webmainMain worktree4 Services · 1 Job · 1 Foreign process");
    expect(header("web-login")).toBe("web-loginfeature/login1 Service · 1 Job");
    // The Daemon sends no branch for a Worktree git no longer lists.
    expect(header("web-old")).toBe("web-oldRemoved1 Service");
  });

  it("mark a failure that is not Seen, and a Seen one with its word only", async () => {
    const unseen = await overview(answered(tiles, { needsYou: [API_FAILURE] }));
    const failed = group(unseen, "web-login").querySelector(".tile");
    expect(failed).toHaveAttribute("data-failed", "true");
    expect(failed).not.toHaveAttribute("data-seen");
    cleanup();
    clearMocks();

    const pane = await overview(answered(tiles, { seen: [API_KEY] }));
    const tile = group(pane, "web-login").querySelector(".tile");
    expect(tile).toHaveAttribute("data-seen", "true");
    expect(tile).not.toHaveAttribute("data-failed");
    expect(tile?.querySelector(".tile-kind")).toHaveTextContent("Process · exited 1, seen");
  });

  it("pick the item of a tile into the drawer", async () => {
    const pane = await overview();

    const tile = within(group(pane, "web")).getByRole("button", { name: /^db/ });
    fireEvent.click(tile);
    fireEvent.click(screen.getByRole("button", { name: "Show Output" }));

    expect(tile).toHaveAttribute("aria-pressed", "true");
    expect(
      within(screen.getByRole("region", { name: "Output" })).getByRole("heading", { name: "db" }),
    ).toBeInTheDocument();
  });

  it("are drawn when only a Job runs, in a Repository or outside one", async () => {
    const onlyJobs = structuredClone(tiles);
    if (onlyJobs.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    onlyJobs.repositories = [];

    const pane = await overview(answered(onlyJobs));

    expect(groupNames(pane)).toEqual(["Outside Repositories"]);
    expect(within(pane).queryByText("Nothing is running yet")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Output" })).toBeInTheDocument();
  });
});

describe("a group of tiles", () => {
  it("is drawn for a Worktree that holds only a Job, and for one that holds only a Foreign process", async () => {
    const sparse = structuredClone(tiles);
    if (sparse.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const [web, login] = sparse.repositories[0]?.worktrees ?? [];
    if (web === undefined || login === undefined) {
      throw new Error("the recorded answer holds web and web-login");
    }
    Object.assign(web, { services: [], containers: [], jobs: [] });
    Object.assign(login, { services: [] });

    const pane = await overview(answered(sparse));

    expect(groupNames(pane)).toEqual(["web", "web-login", "web-old", "Outside Repositories"]);
  });

  it("is drawn when a Job of a Worktree is the only thing that runs", async () => {
    const lone = structuredClone(tiles);
    if (lone.response !== "status") {
      throw new Error("the recorded answer is a status");
    }
    const login = lone.repositories[0]?.worktrees[1];
    if (login === undefined) {
      throw new Error("the recorded answer holds web-login");
    }
    login.services = [];
    lone.repositories = [{ git_common_dir: "/p/work/acme/web/.git", worktrees: [login] }];
    lone.jobs_outside_repositories = [];

    const pane = await overview(answered(lone));

    expect(groupNames(pane)).toEqual(["web-login"]);
    expect(screen.getByRole("region", { name: "Output" })).toBeInTheDocument();
  });
});

describe("copying from the Overview", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("copies the port of a tile and says so, without picking the tile, then takes the toast away", async () => {
    const written = clipboard();
    const pane = await overview();
    const tile = group(pane, "web").querySelector(".tile") as HTMLElement;
    vi.useFakeTimers();

    await act(async () => {
      fireEvent.click(within(tile).getByRole("button", { name: "Copy port 18731" }));
    });

    expect(written).toEqual(["18731"]);
    expect(screen.getByText("Copied port 18731")).toBeInTheDocument();
    expect(within(tile).getByRole("button", { name: /^api/ })).toHaveAttribute("aria-pressed", "false");

    await act(async () => {
      vi.advanceTimersByTime(2000);
    });
    expect(screen.queryByText("Copied port 18731")).not.toBeInTheDocument();
  });

  it("keeps the latest toast its whole time when a second copy follows", async () => {
    clipboard();
    const pane = await overview();
    const web = group(pane, "web");
    vi.useFakeTimers();

    await act(async () => {
      fireEvent.click(within(web).getByRole("button", { name: "Copy port 18731" }));
    });
    await act(async () => {
      vi.advanceTimersByTime(1500);
    });
    await act(async () => {
      fireEvent.click(within(web).getByRole("button", { name: "Copy port 24050" }));
    });
    await act(async () => {
      vi.advanceTimersByTime(1500);
    });

    expect(screen.getByText("Copied port 24050")).toBeInTheDocument();
    expect(screen.queryByText("Copied port 18731")).not.toBeInTheDocument();
  });

  it("gives the same message its whole time when the same port is copied again", async () => {
    clipboard();
    const pane = await overview();
    const pill = within(group(pane, "web")).getByRole("button", { name: "Copy port 18731" });
    vi.useFakeTimers();

    for (let copy = 0; copy < 2; copy += 1) {
      await act(async () => {
        fireEvent.click(pill);
      });
      await act(async () => {
        vi.advanceTimersByTime(1500);
      });
    }

    expect(screen.getByText("Copied port 18731")).toBeInTheDocument();
  });

  it("says nothing was copied when the clipboard refuses", async () => {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: () => Promise.reject(new Error("denied")) },
    });
    const pane = await overview();

    await act(async () => {
      fireEvent.click(within(group(pane, "web")).getByRole("button", { name: "Copy port 18731" }));
    });

    expect(screen.queryByText("Copied port 18731")).not.toBeInTheDocument();
  });

  it("says the kill command of a line of Needs you was copied", async () => {
    clipboard();
    const pane = await overview(answered(tiles, { needsYou: [FOREIGN] }));

    await act(async () => {
      fireEvent.click(within(needsYouOf(pane)).getByRole("button", { name: "Copy kill 4242" }));
    });

    expect(screen.getByText("Copied kill 4242")).toBeInTheDocument();
  });
});

/**
 * jsdom lays nothing out, so each tile is given the box of a grid of 3 columns: the 6 tiles of `web` on 2 rows, then
 * the 2 of `web-login`, the one of `web-old` and the one outside any Repository, a row each.
 */
function laidOut(pane: HTMLElement): void {
  const at: [top: number, column: number][] = [
    [0, 0],
    [0, 1],
    [0, 2],
    [90, 0],
    [90, 1],
    [90, 2],
    [220, 0],
    [220, 1],
    [350, 0],
    [480, 0],
  ];
  const buttons = [...pane.querySelectorAll<HTMLElement>(".tile-select")];
  expect(buttons).toHaveLength(at.length);
  for (const [index, button] of buttons.entries()) {
    const [top, column] = at[index] ?? [0, 0];
    const left = column * 210;
    button.getBoundingClientRect = () => new DOMRect(left, top, 200, 80);
  }
}

function nameOf(element: Element | null): string {
  return element?.querySelector(".tile-name")?.textContent ?? "";
}

describe("the arrow keys on the tiles", () => {
  /** Focuses the tile `from` of `group`, presses `key` on it, and says which tile has the focus. */
  async function pressing(key: string, from: string, folder: string, modifiers = {}): Promise<string> {
    const pane = await overview();
    laidOut(pane);
    const tile = [...group(pane, folder).querySelectorAll<HTMLElement>(".tile-select")].find(
      (candidate) => nameOf(candidate) === from,
    );
    if (tile === undefined) {
      throw new Error(`no tile ${from}`);
    }
    tile.focus();
    fireEvent.keyDown(tile, { key, ...modifiers });
    return nameOf(document.activeElement);
  }

  it.each([
    ["ArrowRight", "api", "web", "worker"],
    ["ArrowLeft", "worker", "web", "api"],
    ["ArrowRight", "cron", "web", "cron"],
    ["ArrowLeft", "db", "web", "db"],
    ["ArrowDown", "worker", "web", "bun test --watch"],
    ["ArrowUp", "node server.js", "web", "cron"],
    ["ArrowDown", "bun test --watch", "web", "bun run build"],
    ["ArrowDown", "node server.js", "web", "bun run build"],
    ["ArrowUp", "bun run build", "web-login", "bun test --watch"],
    ["ArrowDown", "bun run build", "web-login", "site"],
    ["ArrowUp", "api", "web", "api"],
    ["ArrowDown", "make watch", "Outside Repositories", "make watch"],
  ])("%s from %s of %s goes to %s", async (key, from, folder, to) => {
    expect(await pressing(key, from, folder)).toBe(to);
  });

  it("picks the tile it moves to", async () => {
    await pressing("ArrowRight", "api", "web");

    expect(document.activeElement).toHaveAttribute("aria-pressed", "true");
  });

  it.each(["metaKey", "ctrlKey", "altKey", "shiftKey"])("leaves an arrow with %s alone", async (modifier) => {
    expect(await pressing("ArrowRight", "api", "web", { [modifier]: true })).toBe("api");
  });

  it("keeps the center from scrolling under an arrow on a tile, at an edge too, and leaves other keys be", async () => {
    const pane = await overview();
    laidOut(pane);
    const first = pane.querySelector<HTMLElement>(".tile-select") as HTMLElement;

    // `fireEvent` returns `false` for an event whose default was prevented.
    expect(fireEvent.keyDown(first, { key: "ArrowLeft" })).toBe(false);
    expect(fireEvent.keyDown(first, { key: "Tab" })).toBe(true);
  });

  it("go on from a line of Needs you to the tiles, and back up to it", async () => {
    const pane = await overview(answered(tiles, { needsYou: [FOREIGN] }));
    laidOut(pane);
    const line = pane.querySelector<HTMLElement>(".needs-line .item-select") as HTMLElement;
    line.getBoundingClientRect = () => new DOMRect(0, -100, 620, 20);
    line.focus();

    fireEvent.keyDown(line, { key: "ArrowDown" });

    expect(document.activeElement).toHaveClass("tile-select");
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowUp" });
    expect(document.activeElement).toBe(line);
  });

  it("does not move from a port pill, which is not a tile", async () => {
    const pane = await overview();
    laidOut(pane);
    const pill = within(group(pane, "web")).getByRole("button", { name: "Copy port 18731" });
    pill.focus();

    fireEvent.keyDown(pill, { key: "ArrowRight" });

    expect(document.activeElement).toBe(pill);
  });
});

// WebKit on macOS, the engine of the window, gives no focus to a clicked button: a tile is picked and the focus stays on
// the body. jsdom gives none to a click either.
describe("the arrow keys once a tile is picked without the focus", () => {
  async function picked(): Promise<{ pane: HTMLElement; names: () => string[] }> {
    const pane = await overview();
    laidOut(pane);
    fireEvent.click(within(group(pane, "web")).getByRole("button", { name: /^api/ }));
    expect(document.activeElement).toBe(document.body);
    const names = (): string[] =>
      [...pane.querySelectorAll('.tile-select[aria-pressed="true"] .tile-name')].map(
        (name) => name.textContent ?? "",
      );
    return { pane, names };
  }

  /** Presses the right arrow where the focus is, and says whether the window left its default alone. */
  function right(): boolean {
    return fireEvent.keyDown(document.activeElement ?? document.body, { key: "ArrowRight" });
  }

  it("move from the picked tile, and give the focus to the tile they pick", async () => {
    const { names } = await picked();

    expect(right()).toBe(false);

    expect(names()).toEqual(["worker"]);
    expect(nameOf(document.activeElement)).toBe("worker");
  });

  it("do nothing while no tile is picked", async () => {
    const pane = await overview();
    laidOut(pane);

    expect(right()).toBe(true);
    expect(document.activeElement).toBe(document.body);
  });

  it("are left to the drawer once the developer pressed in it, until they press in the center again", async () => {
    const { pane, names } = await picked();

    fireEvent.mouseDown(screen.getByRole("region", { name: "Output" }));
    expect(right()).toBe(true);
    expect(names()).toEqual(["api"]);

    fireEvent.mouseDown(pane);
    expect(right()).toBe(false);
    expect(names()).toEqual(["worker"]);
  });

  it("are left to another control that has the focus", async () => {
    const { names } = await picked();
    screen.getByRole("button", { name: "Refresh" }).focus();

    expect(right()).toBe(true);
    expect(names()).toEqual(["api"]);
  });

  it("are left to a sheet that is open, even with the focus on nothing", async () => {
    const { names } = await picked();
    await act(async () => {
      await emit("menu-choice", "release");
    });
    await screen.findByRole("dialog");
    (document.activeElement as HTMLElement).blur();

    expect(right()).toBe(true);
    expect(names()).toEqual(["api"]);
  });
});

describe("a Seen failure", () => {
  it("keeps the shape of its glyph and draws it muted, on its line and on its tile", async () => {
    const pane = await overview(answered(tiles, { seen: [API_KEY] }));

    for (const where of [
      within(needsYouOf(pane)).getByRole("list", { name: "Seen" }),
      group(pane, "web-login"),
    ]) {
      const glyph = where.querySelector("li svg");
      expect(glyph).toHaveAttribute("data-glyph", "failure");
      expect(glyph?.closest(".state-glyph")).toHaveClass("tone-muted");
    }
  });

  it("is red while it is not Seen, on its line and on its tile", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE] }));

    for (const where of [needsYouOf(pane), group(pane, "web-login")]) {
      expect(where.querySelector("li svg")?.closest(".state-glyph")).toHaveClass("tone-fail");
    }
  });
});

describe("a long text on a tile", () => {
  it("has the whole name of its item in a title", async () => {
    const pane = await overview();

    const name = group(pane, "web").querySelector(".tile-name");
    expect(name).toHaveAttribute("title", "api");
    expect(within(pane).getByText("bun test --watch")).toHaveAttribute("title", "bun test --watch");
  });

  it("gives a start of today its time, and the whole date in a title", async () => {
    const pane = await overview();

    const facts = group(pane, "web").querySelector(".tile-facts");
    expect(facts).toHaveTextContent("started 17:35");
    expect(facts).toHaveAttribute("title", "started 2026-11-05 17:35:00");
  });

  it("gives a start of another day its day and its time, short enough to be read, and the whole date in a title", async () => {
    const pane = await overview(answered(tiles, { needsYou: [API_FAILURE] }));

    const facts = group(pane, "web-login").querySelector(".tile-facts");
    expect(facts?.querySelector(".tile-meta")).toHaveTextContent(/^4 Nov 19:31$/);
    expect(facts).toHaveAttribute("title", "started 2026-11-04 19:31:22");
  });

  it("has no title on a line of facts that says no start", async () => {
    const pane = await overview();

    for (const tile of [...group(pane, "web").querySelectorAll(".tile")]) {
      if (/^cron|^db/.test(tile.querySelector(".tile-name")?.textContent ?? "")) {
        expect(tile.querySelector(".tile-facts")).not.toHaveAttribute("title");
      }
    }
  });
});

describe("the title bar of the Overview", () => {
  it("says Overview, then counts the Services, the Jobs, the Foreign processes and the listed Worktrees", async () => {
    const pane = await overview();

    const title = within(pane).getByRole("heading", { name: "Overview", level: 2 });
    expect(title.closest("header")).toHaveTextContent(
      "6 Services · 3 Jobs · 1 Foreign process · 3 Worktrees in 2 Repositories",
    );
  });
});
