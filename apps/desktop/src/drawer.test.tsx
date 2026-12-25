import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type FailureKey, type NeedsYou, type Update } from "./daemon";
import { MENU_CHOICE } from "./menu";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { Response } from "./protocol/Response";

const AT = Date.UTC(2026, 10, 5, 19, 35, 0);
const PATH = "/p/work/acme/web-fix";

/** A Worktree with a healthy Service, one that crashed, a Foreign process, and another Worktree where nothing runs. */
const scene: Response = {
  response: "status",
  repositories: [
    {
      git_common_dir: "/p/work/acme/web/.git",
      worktrees: [
        {
          path: PATH,
          slug: "web_fix",
          main: false,
          branch: "web-fix",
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
              started_at: AT - 90_000,
              restartable: true,
              state: "ended",
              end: { kind: "exited", code: 1 },
            },
          ],
          jobs: [],
          foreign: [{ kind: "process", pid: 4812, command: "node server.js", ports: [3000] }],
          containers: [],
        },
        {
          path: "/p/work/acme/web-idle",
          slug: "web_idle",
          main: false,
          branch: "web-idle",
          listed: true,
          services: [],
          jobs: [],
          foreign: [],
          containers: [],
        },
      ],
    },
  ],
  jobs_outside_repositories: [],
};

const API_KEY: FailureKey = { kind: "service", worktree: PATH, service: "api", started_at: AT - 90_000 };
const API_FAILURE: NeedsYou = { ...API_KEY, kind: "service", end: { kind: "exited", code: 1 } };
const FOREIGN: NeedsYou = {
  kind: "foreign",
  worktree: PATH,
  process: { kind: "process", pid: 4812, command: "node server.js", ports: [3000] },
};

function answered(needsYou: NeedsYou[] = [], seen: FailureKey[] = []): Update {
  return { at_ms: AT, response: scene, needs_you: needsYou, seen };
}

interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side: every command the window sends is kept, and `answers` says what an action returns. */
function rust(last: Update, answers: Record<string, () => unknown> = {}): Call[] {
  const calls: Call[] = [];
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      const answer = answers[command];
      if (answer !== undefined) {
        return answer();
      }
      switch (command) {
        case "last_update":
          return last;
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "restart_service":
          return { response: "up", services: [] };
        case "stop_service":
          return { response: "down", stopped: [] };
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
        case "open_worktree":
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

/** Opens the Worktree where everything runs, and answers its screen. */
async function openWorktree(): Promise<HTMLElement> {
  render(<App store={createDaemonStore()} />);
  fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
  const center = screen.getByRole("main");
  await within(center).findByRole("heading", { name: "Services" });
  return center;
}

function pick(center: HTMLElement, name: RegExp): void {
  fireEvent.click(within(center).getByRole("button", { name }));
}

function drawer(): HTMLElement {
  return screen.getByRole("region", { name: "Output" });
}

/** The header of the drawer, which only an open drawer shows: a collapsed one hides it from sight and from the keyboard. */
function header(): HTMLElement | null {
  return within(drawer()).queryByRole("region", { name: "Selection" });
}

function handle(): HTMLElement {
  return within(drawer()).getByRole("separator", { name: "Resize Output" });
}

async function choose(choice: MenuChoice): Promise<void> {
  await act(async () => {
    await emit(MENU_CHOICE, choice);
  });
}

async function tick(update: Update): Promise<void> {
  await act(async () => {
    await emit("daemon-update", update);
  });
}

beforeEach(() => {
  vi.stubGlobal("innerHeight", 720);
});

afterEach(() => {
  cleanup();
  clearMocks();
  vi.unstubAllGlobals();
});

describe("the Output drawer", () => {
  it("takes the place of the right inspector, under the center", async () => {
    rust(answered());
    const center = await openWorktree();

    expect(screen.queryByRole("complementary")).toBeNull();
    expect(center.compareDocumentPosition(drawer()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("stays collapsed when nothing fails, though an item is picked, and follows its output all the same", async () => {
    const calls = rust(answered());
    pick(await openWorktree(), /^web/);

    await waitFor(() => {
      expect(calls.map((call) => call.command)).toContain("follow_logs");
    });
    expect(header()).toBeNull();
    // Its bar still says whose output it holds.
    expect(drawer()).toHaveTextContent("web");
    expect(within(drawer()).getByRole("button", { name: "Show Output" })).toBeVisible();
  });

  it("does not take a Foreign process or a failure already Seen for something that fails", async () => {
    rust(answered([FOREIGN], [API_KEY]));
    pick(await openWorktree(), /^api/);

    expect(header()).toBeNull();
  });

  it("opens on the item picked while something fails", async () => {
    rust(answered([API_FAILURE]));
    pick(await openWorktree(), /^api/);

    expect(header()).toBeVisible();
    expect(within(drawer()).getByText("Exited with code 1.")).toBeInTheDocument();
  });

  it("keeps the output on show once the failure is over, and collapses for the next item", async () => {
    rust(answered([API_FAILURE]));
    const center = await openWorktree();
    pick(center, /^api/);

    await tick(answered([], [API_KEY]));
    expect(header()).toBeVisible();

    pick(center, /^web/);
    expect(header()).toBeNull();
    pick(center, /^api/);
    expect(header()).toBeNull();
  });

  it("is shown and hidden by Show Output of the menu bar, whatever fails", async () => {
    rust(answered([API_FAILURE]));
    const center = await openWorktree();
    pick(center, /^api/);

    await choose("show-output");
    expect(header()).toBeNull();
    pick(center, /^web/);
    expect(header()).toBeNull();

    await choose("show-output");
    expect(header()).toBeVisible();
    await tick(answered());
    expect(header()).toBeVisible();
  });

  it("is shown and hidden by the button of its bar", async () => {
    rust(answered());
    pick(await openWorktree(), /^web/);

    fireEvent.click(within(drawer()).getByRole("button", { name: "Show Output" }));
    expect(header()).toBeVisible();

    fireEvent.click(within(drawer()).getByRole("button", { name: "Hide Output" }));
    expect(header()).toBeNull();
  });

  it("keeps how the developer left it from one screen to another", async () => {
    rust(answered());
    pick(await openWorktree(), /^web/);
    await choose("show-output");

    await choose("overview");
    const overview = await screen.findByRole("region", { name: "Overview" });
    pick(overview, /^web/);

    expect(header()).toBeVisible();
  });

  it("asks for a pick while nothing is picked", async () => {
    rust(answered());
    await openWorktree();

    await choose("show-output");

    expect(within(drawer()).getByText("Select a Service or a Job to see its output.")).toBeVisible();
  });

  it("is not drawn in a Worktree where nothing runs", async () => {
    rust(answered());
    await openWorktree();

    fireEvent.click(screen.getByRole("button", { name: /^web-idle/ }));

    expect(await screen.findByText("Nothing runs in this Worktree.")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Output" })).toBeNull();
  });
});

describe("the menu bar while the Output drawer is collapsed", () => {
  it("restarts and stops the item picked", async () => {
    const calls = rust(answered());
    pick(await openWorktree(), /^web/);
    expect(header()).toBeNull();

    await choose("restart");
    await waitFor(() => {
      expect(calls).toContainEqual({ command: "restart_service", args: { service: "web", cwd: PATH } });
    });
    await waitFor(() => {
      expect(calls.map((call) => call.command)).toContain("refresh");
    });
    await choose("stop");
    await waitFor(() => {
      expect(calls).toContainEqual({ command: "stop_service", args: { service: "web", cwd: PATH } });
    });
    expect(header()).toBeNull();
  });

  it("opens the drawer to say why a Restart was refused", async () => {
    rust(answered(), { restart_service: () => ({ response: "error", message: "no environment is held" }) });
    pick(await openWorktree(), /^web/);

    await choose("restart");

    expect(await within(drawer()).findByRole("alert")).toHaveTextContent("no environment is held");
    expect(header()).toBeVisible();
  });

  it("opens the Find of the output and the drawer with it", async () => {
    rust(answered());
    pick(await openWorktree(), /^web/);

    await choose("find-in-output");

    const field = within(drawer()).getByRole("searchbox", { name: "Find in output" });
    expect(field).toHaveFocus();
    expect(header()).toBeVisible();
  });

  it("opens and reveals the Worktree of the item picked", async () => {
    const calls = rust(answered());
    pick(await openWorktree(), /^web/);

    await choose("open-in-editor");
    await choose("open-in-terminal");
    await choose("reveal-in-finder");

    await waitFor(() => {
      expect(calls.filter((call) => call.command.endsWith("_worktree"))).toEqual([
        { command: "open_worktree", args: { path: PATH, with: "editor" } },
        { command: "open_worktree", args: { path: PATH, with: "terminal" } },
        { command: "reveal_worktree", args: { path: PATH } },
      ]);
    });
    expect(header()).toBeNull();
  });

  it("says why the Worktree did not open, until another one is on screen", async () => {
    rust(answered(), {
      open_worktree: () => Promise.reject({ kind: "launch", message: "cannot open /p/work/acme/web-fix" }),
    });
    pick(await openWorktree(), /^web/);

    await choose("open-in-terminal");
    expect(await screen.findByText("cannot open /p/work/acme/web-fix")).toHaveAttribute("role", "alert");

    fireEvent.click(screen.getByRole("button", { name: /^web-idle/ }));
    await screen.findByText("Nothing runs in this Worktree.");
    expect(screen.queryByText("cannot open /p/work/acme/web-fix")).toBeNull();
  });
});

describe("the size of the Output drawer", () => {
  /** The height the window draws the drawer at, empty while it is collapsed. */
  const height = (): string => drawer().style.height;
  const value = (): number => Number(handle().getAttribute("aria-valuenow"));

  async function openDrawer(): Promise<void> {
    rust(answered());
    pick(await openWorktree(), /^web/);
    await choose("show-output");
  }

  /** Drags the handle from `from` to `to`, both measured from the top of the window. */
  function drag(from: number, to: number): void {
    const target = handle();
    target.setPointerCapture = () => undefined;
    fireEvent.pointerDown(target, { button: 0, clientY: from });
    fireEvent.pointerMove(target, { clientY: to });
    fireEvent.pointerUp(target, { clientY: to });
  }

  /** Makes the window `next` px high, as a system resize does. */
  function resizeWindow(next: number): void {
    vi.stubGlobal("innerHeight", next);
    fireEvent(window, new Event("resize"));
  }

  it("is 40 percent of the window until the developer sizes it, and follows the window", async () => {
    await openDrawer();
    expect(height()).toBe("288px");
    expect(value()).toBe(288);

    resizeWindow(600);
    expect(height()).toBe("240px");
    expect(value()).toBe(240);

    // Never less than the least height, which leaves room for the header and some lines.
    resizeWindow(480);
    expect(height()).toBe("200px");
    expect(value()).toBe(200);
  });

  it("announces the height it is drawn at when the window gets too low for the one it was given", async () => {
    await openDrawer();
    for (let press = 0; press < 40; press += 1) {
      fireEvent.keyDown(handle(), { key: "ArrowUp" });
    }
    // 720 px less the 36 of the bottom bar and the 200 the center keeps.
    expect(value()).toBe(484);

    resizeWindow(480);
    expect(height()).toBe("244px");
    expect(value()).toBe(244);
    expect(Number(handle().getAttribute("aria-valuemax"))).toBe(244);
    // An arrow key moves the edge from where it is drawn.
    fireEvent.keyDown(handle(), { key: "ArrowDown" });
    expect(height()).toBe("220px");
  });

  it("takes back the height it was given once the window is tall enough again", async () => {
    await openDrawer();
    drag(432, 300);
    expect(height()).toBe("420px");

    resizeWindow(480);
    expect(height()).toBe("244px");
    resizeWindow(900);

    expect(height()).toBe("420px");
    expect(value()).toBe(420);
  });

  it("announces the height of its bar while it is collapsed, whatever the window", async () => {
    await openDrawer();
    await choose("show-output");

    resizeWindow(480);

    expect(height()).toBe("");
    expect(value()).toBe(38);
  });

  it("grows and shrinks with the arrow keys on its handle, within its bounds", async () => {
    await openDrawer();
    expect(handle()).toHaveAttribute("tabindex", "0");

    fireEvent.keyDown(handle(), { key: "ArrowUp" });
    expect(height()).toBe("312px");
    expect(value()).toBe(312);
    fireEvent.keyDown(handle(), { key: "ArrowDown" });
    fireEvent.keyDown(handle(), { key: "ArrowDown" });
    expect(height()).toBe("264px");

    for (let press = 0; press < 40; press += 1) {
      fireEvent.keyDown(handle(), { key: "ArrowUp" });
    }
    expect(value()).toBe(Number(handle().getAttribute("aria-valuemax")));
    expect(value()).toBe(484);
    for (let press = 0; press < 40; press += 1) {
      fireEvent.keyDown(handle(), { key: "ArrowDown" });
    }
    expect(value()).toBe(200);
    expect(header()).toBeVisible();
  });

  it("opens from the keyboard at the height it had", async () => {
    await openDrawer();
    fireEvent.keyDown(handle(), { key: "ArrowUp" });
    await choose("show-output");
    expect(header()).toBeNull();
    expect(height()).toBe("");
    fireEvent.keyDown(handle(), { key: "ArrowDown" });
    expect(header()).toBeNull();

    fireEvent.keyDown(handle(), { key: "ArrowUp" });

    expect(header()).toBeVisible();
    expect(height()).toBe("312px");
  });

  it("follows the pointer that drags its top edge", async () => {
    await openDrawer();

    drag(432, 400);
    expect(height()).toBe("320px");

    // Past the bound, the center keeps its room.
    drag(400, 10);
    expect(height()).toBe("484px");
  });

  it("lets go of the pointer once the button is up", async () => {
    await openDrawer();
    drag(432, 400);

    fireEvent.pointerMove(handle(), { clientY: 100 });

    expect(height()).toBe("320px");
  });

  it("collapses when it is dragged to the bottom, and opens when it is dragged up", async () => {
    await openDrawer();

    drag(432, 700);
    expect(header()).toBeNull();

    drag(682, 420);
    expect(header()).toBeVisible();
    expect(height()).toBe("300px");
  });

  it("is shown and hidden by a double click on its handle", async () => {
    await openDrawer();

    fireEvent.doubleClick(handle());
    expect(header()).toBeNull();

    fireEvent.doubleClick(handle());
    expect(header()).toBeVisible();
  });
});
