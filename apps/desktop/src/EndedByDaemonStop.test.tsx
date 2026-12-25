import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type NeedsYou, type Update } from "./daemon";
import type { ContextEntry } from "./protocol/ContextEntry";
import type { EndedByDaemonStop } from "./protocol/EndedByDaemonStop";
import type { EndedLabel } from "./protocol/EndedLabel";
import type { Response } from "./protocol/Response";
import type { StatusReport } from "./protocol/StatusReport";

const AT = Date.UTC(2026, 11, 25, 19, 35, 0);
const PATH = "/p/work/acme/web-fix";
const COMMAND = `(cd ${PATH} && procly up web && procly up worker)`;

const ENDED: EndedByDaemonStop = {
  services: ["web", "worker"],
  jobs: [{ id: "ea79fa81", command: "bun test --watch", cwd: PATH }],
  start_command: COMMAND,
};

/** The words Rust gives the line of `ENDED`. */
const LABEL: EndedLabel = { name: "web, worker", word: "ended by a Daemon stop", jobs: "1 Job interrupted" };

/** What a Daemon that just restarted reports: nothing runs, and `ended` is what the one before it ended in `web-fix`. */
function report(ended: EndedByDaemonStop | null): StatusReport {
  return {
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
            services: ["web", "worker"].map((service) => ({
              service,
              port: null,
              reattached: false,
              started_at: 0,
              restartable: false,
              state: "stopped" as const,
            })),
            jobs: [],
            ...(ended === null ? {} : { ended_by_daemon_stop: ended }),
          },
        ],
      },
    ],
    jobs_outside_repositories: [],
  };
}

function update(ended: EndedByDaemonStop | null, label: EndedLabel): Update {
  const needs_you: NeedsYou[] =
    ended === null ? [] : [{ kind: "ended_by_daemon_stop", worktree: PATH, label, ended }];
  return { at_ms: AT, response: { response: "status", ...report(ended) }, needs_you, seen: [] };
}

interface Rust {
  calls: { command: string; args: unknown }[];
  copied: string[];
}

/**
 * Plays the Rust side and the clipboard. `label` is the words Rust gives the line of `ended`, `dismissed` what the
 * Daemon answers a dismiss with.
 */
function rust(
  ended: EndedByDaemonStop | null,
  { label = LABEL, dismissed }: { label?: EndedLabel; dismissed?: Response } = {},
): Rust {
  const calls: Rust["calls"] = [];
  const copied: string[] = [];
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      switch (command) {
        case "last_update":
          return update(ended, label);
        // The drawer follows what is picked: it waits for output that never comes.
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "dismiss_ended":
          return dismissed ?? { response: "status", ...report(null) };
        case "refresh":
        case "stop_follow":
        case "show_context_menu":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        copied.push(text);
        return Promise.resolve();
      },
    },
  });
  return { calls, copied };
}

/** The commands the window sent that act on the Daemon, with their arguments. */
function acts(calls: Rust["calls"]): Rust["calls"] {
  return calls.filter(({ command }) => /start|stop_service|dismiss|release/.test(command));
}

const toast = (): HTMLElement => document.querySelector(".toast-region") as HTMLElement;

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("what a Daemon stop ended, in Needs you", () => {
  async function needsYou(): Promise<HTMLElement> {
    render(<App store={createDaemonStore()} />);
    return screen.findByRole("region", { name: "Needs you" });
  }

  it("is one line for the Worktree, with its Services, its interrupted Jobs and the command that starts the Services", async () => {
    const { calls } = rust(ENDED);

    const lines = within(await needsYou()).getAllByRole("listitem");

    expect(lines).toHaveLength(1);
    const line = lines[0] as HTMLElement;
    expect(line.querySelector(".item-name")).toHaveTextContent("web, worker");
    expect(line.querySelector(".word")).toHaveTextContent("ended by a Daemon stop");
    expect(line.querySelector(".item-where")).toHaveTextContent("web-fix");
    expect(within(line).getByText("1 Job interrupted")).toHaveAttribute("title", "bun test --watch");
    expect(line.querySelector(".copybox code")?.textContent).toBe(COMMAND);
    // Nothing starts on its own.
    expect(acts(calls)).toEqual([]);
  });

  it("copies the start command, says so, and starts nothing", async () => {
    const { calls, copied } = rust(ENDED);
    const needs = await needsYou();

    fireEvent.click(within(needs).getByRole("button", { name: "Copy the start command" }));

    expect(copied).toEqual([COMMAND]);
    await waitFor(() => {
      expect(toast()).toHaveTextContent("Copied the command");
    });
    expect(acts(calls)).toEqual([]);
  });

  it("dismisses the list of its Worktree, then asks the poller for the answer without it", async () => {
    const { calls } = rust(ENDED);
    const needs = await needsYou();

    fireEvent.click(within(needs).getByRole("button", { name: "Dismiss, web-fix" }));

    await waitFor(() => {
      expect(calls.map(({ command }) => command)).toContain("refresh");
    });
    expect(acts(calls)).toEqual([{ command: "dismiss_ended", args: { cwd: PATH } }]);
  });

  it("says why the Daemon refused a dismiss", async () => {
    rust(ENDED, { dismissed: { response: "error", message: "cannot write /p/state/ended.json" } });
    const needs = await needsYou();

    fireEvent.click(within(needs).getByRole("button", { name: "Dismiss, web-fix" }));

    expect(await within(needs).findByRole("alert")).toHaveTextContent("cannot write /p/state/ended.json");
  });

  it("offers no command to copy when only Jobs were interrupted, which nothing starts again", async () => {
    const label = { name: "bun test --watch", word: "interrupted by a Daemon stop", jobs: null };
    rust({ services: [], jobs: ENDED.jobs }, { label });

    const needs = await needsYou();

    const line = within(needs).getByRole("listitem");
    expect(line.querySelector(".item-name")).toHaveTextContent("bun test --watch");
    expect(line.querySelector(".word")).toHaveTextContent("interrupted by a Daemon stop");
    expect(within(line).queryByText(/interrupted$/)).toBeNull();
    expect(within(line).queryByRole("button", { name: "Copy the start command" })).toBeNull();
    expect(within(line).getByRole("button", { name: "Dismiss, web-fix" })).toBeInTheDocument();
  });

  it("is kept by a filter that names one of its Services or Jobs, and by no other", async () => {
    rust(ENDED);
    await needsYou();
    const field = screen.getByRole("textbox", { name: "Filter this screen" });

    for (const text of ["worker", "watch"]) {
      fireEvent.change(field, { target: { value: text } });
      expect(within(screen.getByRole("region", { name: "Needs you" })).getAllByRole("listitem")).toHaveLength(
        1,
      );
      expect(screen.queryByText(/Nothing on this screen matches/)).toBeNull();
    }
    fireEvent.change(field, { target: { value: "billing" } });
    expect(screen.queryByRole("region", { name: "Needs you" })).toBeNull();
  });

  it("gives the Worktree its reason line in the sidebar", async () => {
    rust(ENDED);
    await needsYou();

    const reason = screen.getByRole("navigation", { name: "Worktrees" }).querySelector(".row-reason");
    expect(reason).toHaveTextContent("web, worker ended by a Daemon stop");
  });
});

describe("what a Daemon stop ended, on the Worktree", () => {
  async function section(): Promise<HTMLElement> {
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    return within(screen.getByRole("main")).findByRole("region", { name: "Ended by a Daemon stop" });
  }

  it("lists each Service and each interrupted Job, with the command to copy", async () => {
    const { copied } = rust(ENDED);

    const ended = await section();

    expect(
      within(ended)
        .getAllByRole("listitem")
        .map((item) => [
          item.querySelector(".item-name")?.textContent,
          item.querySelector(".word")?.textContent,
        ]),
    ).toEqual([
      ["web", "ended"],
      ["worker", "ended"],
      ["bun test --watch", "interrupted"],
    ]);
    fireEvent.click(within(ended).getByRole("button", { name: "Copy the start command" }));
    expect(copied).toEqual([COMMAND]);
  });

  /** The last line of the tile of each Service on the screen, by its name. */
  function tileMetas(): (string | null | undefined)[][] {
    const services = within(screen.getByRole("main")).getByRole("region", { name: "Services" });
    return [...services.querySelectorAll(".tile")].map((tile) => [
      tile.querySelector(".tile-name")?.textContent,
      tile.querySelector(".tile-meta")?.textContent,
    ]);
  }

  it("says on the tile of a listed Service that a Daemon stop ended it, and on no other tile", async () => {
    rust({ ...ENDED, services: ["web"] });

    await section();

    expect(tileMetas()).toEqual([
      ["web", "ended by a Daemon stop"],
      ["worker", "never started"],
    ]);
  });

  it("says so on the tile of a Service that a listed Group covered", async () => {
    rust({ ...ENDED, services: ["dev"], covered: ["web"] });

    await section();

    expect(tileMetas()).toEqual([
      ["web", "ended by a Daemon stop"],
      ["worker", "never started"],
    ]);
  });

  /** Picks the tile of `service` and returns the drawer that explains it. */
  async function drawerOf(service: string): Promise<HTMLElement> {
    await section();
    const services = within(screen.getByRole("main")).getByRole("region", { name: "Services" });
    fireEvent.click(within(services).getByRole("button", { name: new RegExp(`^${service}`) }));
    fireEvent.click(screen.getByRole("button", { name: "Show Output" }));
    return screen.getByRole("region", { name: "Output" });
  }

  it.each([
    ["the list names", { services: ["web"] }],
    ["a listed Group covers", { services: ["dev"], covered: ["web"] }],
  ])("says in the drawer that a Daemon stop ended a Service %s, and how to start it", async (_, listed) => {
    rust({ ...ENDED, ...listed });

    const drawer = await drawerOf("web");

    expect(
      await within(drawer).findByText("Ended by a Daemon stop, and nothing started it again."),
    ).toBeInTheDocument();
    expect(drawer).toHaveTextContent(
      `Next Run ${COMMAND} to start again what the stop ended in this Worktree.`,
    );
    expect(within(drawer).queryByText("Declared, never started.")).toBeNull();
  });

  it.each([
    ["the list names", { services: ["web"] }],
    ["a listed Group covers", { services: ["dev"], covered: ["web"] }],
  ])("gives in the drawer, for a Service %s, the command of the Next line to copy", async (_, listed) => {
    const { calls, copied } = rust({ ...ENDED, ...listed });

    const drawer = await drawerOf("web");

    expect(drawer.querySelector(".copybox code")?.textContent).toBe(COMMAND);
    // Enter runs "Copy Up Command", which the bottom bar names.
    expect(screen.getByRole("button", { name: "Copy Up Command" })).toBeInTheDocument();
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(copied).toEqual([COMMAND]);
    expect(acts(calls)).toEqual([]);
  });

  it.each([
    ["the list names", { services: ["web"] }],
    ["a listed Group covers", { services: ["dev"], covered: ["web"] }],
  ])("gives in the right-click menu, for a Service %s, the command of the Next line", async (_, listed) => {
    const { calls } = rust({ ...ENDED, ...listed });
    await section();
    const services = within(screen.getByRole("main")).getByRole("region", { name: "Services" });

    /** The text "Copy Up Command" copies, in the menu a right-click on the tile of `service` shows. */
    async function upCommandOf(service: string): Promise<string | undefined> {
      const shown = (): Rust["calls"] => calls.filter(({ command }) => command === "show_context_menu");
      const before = shown().length;
      fireEvent.contextMenu(within(services).getByRole("button", { name: new RegExp(`^${service}`) }));
      await waitFor(() => {
        expect(shown()).toHaveLength(before + 1);
      });
      const { entries } = (shown()[before] as Rust["calls"][number]).args as { entries: ContextEntry[] };
      return entries.flatMap((entry) =>
        entry.kind === "copy" && entry.title === "Copy Up Command" ? [entry.text] : [],
      )[0];
    }

    expect(await upCommandOf("web")).toBe(COMMAND);
    expect(await upCommandOf("worker")).toBe(`(cd ${PATH} && procly up worker)`);
  });

  it("still says in the drawer that a Service no Daemon stop ended never started", async () => {
    rust({ ...ENDED, services: ["web"] });

    const drawer = await drawerOf("worker");

    expect(await within(drawer).findByText("Declared, never started.")).toBeInTheDocument();
    expect(drawer).toHaveTextContent("Next Nothing to do.");
    expect(drawer.querySelector(".copybox code")?.textContent).toBe(`(cd ${PATH} && procly up worker)`);
  });

  it("dismisses the list from there too", async () => {
    const { calls } = rust(ENDED);
    const ended = await section();

    fireEvent.click(within(ended).getByRole("button", { name: "Dismiss, web-fix" }));

    await waitFor(() => {
      expect(acts(calls)).toEqual([{ command: "dismiss_ended", args: { cwd: PATH } }]);
    });
  });

  it("is kept by a filter that names one of its Jobs, and left out by one that names nothing of it", async () => {
    rust(ENDED);
    await section();
    const field = screen.getByRole("textbox", { name: "Filter this screen" });

    fireEvent.change(field, { target: { value: "watch" } });
    expect(screen.getByRole("region", { name: "Ended by a Daemon stop" })).toBeInTheDocument();
    expect(screen.queryByText(/Nothing on this screen matches/)).toBeNull();

    fireEvent.change(field, { target: { value: "billing" } });
    expect(screen.queryByRole("region", { name: "Ended by a Daemon stop" })).toBeNull();
    expect(screen.getByText(/Nothing on this screen matches/)).toBeInTheDocument();
  });

  it("is not there when the list is empty", async () => {
    rust(null);
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    await within(screen.getByRole("main")).findByRole("region", { name: "Services" });

    expect(screen.queryByRole("region", { name: "Ended by a Daemon stop" })).toBeNull();
  });
});
