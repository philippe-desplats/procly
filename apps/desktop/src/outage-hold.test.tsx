import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { CONTEXT_CHOICE } from "./context-menu";
import { createDaemonStore, type FailureKey, type NeedsYou, type Update } from "./daemon";
import machine from "./fixtures/doctor.json";
import gc from "./fixtures/gc.json";
import release from "./fixtures/release.json";
import { MENU_CHOICE } from "./menu";
import type { ContextEntry } from "./protocol/ContextEntry";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { MenuContext } from "./protocol/MenuContext";
import type { Response } from "./protocol/Response";

const AT = Date.UTC(2026, 10, 7, 21, 0, 0);
const PATH = "/p/work/acme/web";
const NOTHING_SENT = "The Daemon did not answer, nothing was sent";

/** Every command of the window that the Daemon carries out or that changes what it reported. */
const SENDS = [
  "restart_service",
  "stop_service",
  "mark_seen",
  "mark_unseen",
  "preview_release",
  "release_worktree",
  "delete_orphans",
];

/** A Service that runs, a Service that failed, a Job that failed and a Job whose failure is Seen. */
const scene: Response = {
  response: "status",
  repositories: [
    {
      git_common_dir: "/p/work/acme/web/.git",
      worktrees: [
        {
          path: PATH,
          slug: "web",
          main: true,
          branch: "main",
          listed: true,
          services: [
            {
              service: "api",
              port: 18731,
              reattached: false,
              started_at: AT - 60_000,
              restartable: true,
              state: "healthy",
            },
            {
              service: "worker",
              port: null,
              reattached: false,
              started_at: AT - 60_000,
              restartable: true,
              state: "ended",
              end: { kind: "exited", code: 1 },
            },
          ],
          jobs: [
            {
              id: "a4e2ea77",
              command: "sh -c 'exit 3'",
              cwd: PATH,
              state: "ended",
              end: { kind: "exited", code: 3 },
            },
            {
              id: "9d3a1f1b",
              command: "sh -c 'exit 4'",
              cwd: PATH,
              state: "ended",
              end: { kind: "exited", code: 4 },
            },
          ],
          containers: [],
        },
      ],
    },
  ],
  jobs_outside_repositories: [],
};

const needsYou: NeedsYou[] = [
  {
    kind: "service",
    worktree: PATH,
    service: "worker",
    started_at: AT - 60_000,
    end: { kind: "exited", code: 1 },
  },
  {
    kind: "job",
    worktree: PATH,
    id: "a4e2ea77",
    command: "sh -c 'exit 3'",
    end: { kind: "exited", code: 3 },
  },
];

const SEEN: FailureKey = { kind: "job", id: "9d3a1f1b" };

const answered: Update = { at_ms: AT, response: scene, needs_you: needsYou, seen: [SEEN] };

const unanswered: Update = {
  at_ms: AT + 2000,
  failure: { kind: "connection", message: "the daemon did not answer on /p/state/procly.sock" },
  needs_you: needsYou,
  seen: [SEEN],
};

/** No Daemon accepted the connection, which takes the whole window at once. */
const unreachable: Update = {
  at_ms: AT + 2000,
  failure: { kind: "unreachable", message: "the daemon did not answer on /p/state/procly.sock" },
  needs_you: needsYou,
  seen: [SEEN],
};

/** The Daemon took the connection and closed it before any answer. */
const closed: Update = {
  at_ms: AT + 2000,
  failure: { kind: "no_response", message: "the daemon closed the connection without answering" },
  needs_you: needsYou,
  seen: [SEEN],
};

/** A Daemon that answered, though not with a Status. */
const answeredBadly: { name: string; update: Update }[] = [
  {
    name: "an error",
    update: {
      at_ms: AT + 2000,
      response: { response: "error", message: "cannot list the Worktrees" },
      needs_you: needsYou,
      seen: [SEEN],
    },
  },
  {
    name: "an unreadable answer",
    update: {
      at_ms: AT + 2000,
      failure: { kind: "decode", message: "unreadable answer from the daemon" },
      needs_you: needsYou,
      seen: [SEEN],
    },
  },
];

/** The Daemon states that take the window as soon as they are told, with what the toast then says. */
const screensAtOnce: { name: string; update: Update; heading: string; refusal: string }[] = [
  {
    name: "no Daemon",
    update: unreachable,
    heading: "The Daemon is not running",
    refusal: "The Daemon is not running, nothing was sent",
  },
  {
    name: "another protocol version",
    update: {
      at_ms: AT + 2000,
      failure: {
        kind: "protocol_mismatch",
        message: "protocol version 21 is not supported, this procly speaks version 22",
        daemon_protocol: 21,
        app_protocol: 22,
      },
      needs_you: needsYou,
      seen: [SEEN],
    },
    heading: "The Daemon runs an older version",
    refusal: "The Daemon speaks another protocol, nothing was sent",
  },
];

interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side, and keeps every command the window sends. */
function rust(): Call[] {
  const calls: Call[] = [];
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      switch (command) {
        case "last_update":
          return answered;
        case "doctor":
          return machine;
        case "list_orphans":
          return gc;
        case "preview_release":
          return release;
        case "follow_logs":
        case "service_logs":
        case "restart_service":
        case "stop_service":
        case "release_worktree":
        case "delete_orphans":
          return new Promise<void>(() => undefined);
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
        case "show_context_menu":
        case "mark_seen":
        case "mark_unseen":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return calls;
}

const sent = (calls: Call[]): string[] =>
  calls.map((call) => call.command).filter((command) => SENDS.includes(command));

/** The arguments of the newest `command` the window sent. */
function lastArgs<Args>(calls: Call[], command: string): Args {
  const last = calls.filter((call) => call.command === command).at(-1);
  if (last === undefined) {
    throw new Error(`the window sent no ${command}`);
  }
  return last.args as Args;
}

async function tick(update: Update): Promise<void> {
  await act(async () => {
    await emit("daemon-update", update);
  });
}

async function click(element: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(element);
  });
}

async function key(name: string, init: KeyboardEventInit = {}): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key: name, ...init });
  });
}

async function menuBar(choice: MenuChoice): Promise<void> {
  await act(async () => {
    await emit(MENU_CHOICE, choice);
  });
}

const center = (): HTMLElement => screen.getByRole("main");
const drawer = (): HTMLElement => screen.getByRole("region", { name: "Output" });
const button = (within_: HTMLElement, name: string | RegExp): HTMLElement =>
  within(within_).getByRole("button", { name });

/** Opens the screen of the Worktree. */
async function openWorktreeScreen(): Promise<void> {
  const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
  await click(button(sidebar, /^web/));
}

/** Picks the row of the Worktree screen whose name matches `name`, so that the drawer tells about it. */
async function pickRow(name: RegExp): Promise<void> {
  await openWorktreeScreen();
  await click(within(center()).getAllByRole("button", { name })[0]!);
}

/** Right-clicks the row, and answers what chooses the entry `title` of the menu shown, as Rust tells the window. */
async function contextMenu(calls: Call[], row: HTMLElement, title: string): Promise<() => Promise<void>> {
  await act(async () => {
    fireEvent.contextMenu(row);
  });
  const { entries } = lastArgs<{ entries: ContextEntry[] }>(calls, "show_context_menu");
  const index = entries.findIndex((entry) => entry.kind !== "separator" && entry.title === title);
  expect(index, title).toBeGreaterThanOrEqual(0);
  return async () => {
    await act(async () => {
      await emit(CONTEXT_CHOICE, index);
    });
  };
}

const panel = (): HTMLElement => screen.getByRole("dialog", { name: "Actions" });
const field = (): HTMLElement => within(panel()).getByRole("combobox", { name: "Search for actions" });
const highlighted = (): string =>
  within(panel()).queryByRole("option", { selected: true })?.querySelector(".actions-label")?.textContent ??
  "";

/** Clicks the entry `name` of the Actions panel. */
async function panelClick(name: RegExp): Promise<void> {
  await key("k", { metaKey: true });
  await menuBar("actions");
  await click(within(panel()).getByRole("option", { name }));
}

/** Reaches the entry `label` of the Actions panel with the arrows, then presses Enter. */
async function panelArrows(label: string): Promise<void> {
  await menuBar("actions");
  for (let step = 0; step < 30 && highlighted() !== label; step += 1) {
    await key("ArrowDown");
  }
  expect(highlighted()).toBe(label);
  await key("Enter");
}

/** Types `text` in the Actions panel, then presses Enter. */
async function panelTyped(text: string): Promise<void> {
  await menuBar("actions");
  await act(async () => {
    fireEvent.change(field(), { target: { value: text } });
  });
  await key("Enter");
}

/** One way the developer asks for a command: how to get there while the Daemon answers, then the gesture. */
interface Surface {
  name: string;
  command: string;
  /** Returns the gesture. Whatever it sends on the way there is forgotten. */
  reach: (calls: Call[]) => Promise<() => Promise<void>>;
  /** Whether the gesture is made inside a sheet, which stays open. */
  inSheet?: boolean;
  /** Whether the gesture can still be made once the blocking screen has taken the window. */
  outlives?: boolean;
}

const onRow = (row: RegExp, gesture: () => Promise<void>) => async (): Promise<() => Promise<void>> => {
  await pickRow(row);
  return gesture;
};

const surfaces: Surface[] = [
  {
    name: "Stop in the drawer",
    command: "stop_service",
    reach: onRow(/^api/, () => click(button(drawer(), "Stop api"))),
  },
  {
    name: "Restart in the drawer",
    command: "restart_service",
    reach: onRow(/^api/, () => click(button(drawer(), "Restart api"))),
  },
  {
    name: "Mark as Seen in the drawer",
    command: "mark_seen",
    reach: onRow(/^worker/, () => click(button(drawer(), "Mark as Seen"))),
  },
  {
    name: "Restart of the menu bar",
    command: "restart_service",
    reach: onRow(/^api/, () => menuBar("restart")),
  },
  { name: "Stop of the menu bar", command: "stop_service", reach: onRow(/^api/, () => menuBar("stop")) },
  {
    name: "Mark as Seen of the menu bar",
    command: "mark_seen",
    reach: onRow(/^worker/, () => menuBar("mark-seen")),
  },
  {
    name: "Restart of Needs you",
    command: "restart_service",
    reach: async () => () => click(button(center(), "Restart worker")),
  },
  {
    name: "Mark as Seen of Needs you",
    command: "mark_seen",
    reach: async () => () => click(button(center(), "Mark as Seen, worker")),
  },
  {
    name: "Stop of the context menu of a row, shown before the outage",
    command: "stop_service",
    outlives: true,
    reach: async (calls) => {
      await openWorktreeScreen();
      return contextMenu(calls, within(center()).getAllByRole("button", { name: /^api/ })[0]!, "Stop");
    },
  },
  {
    name: "Mark as Seen of the context menu of a row",
    command: "mark_seen",
    outlives: true,
    reach: async (calls) => {
      await openWorktreeScreen();
      return contextMenu(calls, within(center()).getByRole("button", { name: /exit 3/ }), "Mark as Seen");
    },
  },
  {
    name: "Mark as Unseen of the context menu of a row",
    command: "mark_unseen",
    outlives: true,
    reach: async (calls) => {
      await openWorktreeScreen();
      return contextMenu(calls, within(center()).getByRole("button", { name: /exit 4/ }), "Mark as Unseen");
    },
  },
  {
    name: "Release Worktree… of the context menu of a Worktree",
    command: "preview_release",
    outlives: true,
    reach: async (calls) => {
      const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
      return contextMenu(calls, button(sidebar, /^web/), "Release Worktree…");
    },
  },
  {
    name: "Release Worktree of the menu bar",
    command: "preview_release",
    reach: async () => {
      await openWorktreeScreen();
      return () => menuBar("release");
    },
  },
  {
    name: "Release… of the Worktree screen",
    command: "preview_release",
    reach: async () => {
      await openWorktreeScreen();
      return () => click(button(center(), "Release…"));
    },
  },
  {
    name: "the confirmation of a release, open before the outage",
    command: "release_worktree",
    inSheet: true,
    reach: async () => {
      await openWorktreeScreen();
      await click(button(center(), "Release…"));
      return () => click(button(screen.getByRole("dialog"), /^(Release|Stop)/));
    },
  },
  {
    name: "Restart clicked in the Actions panel",
    command: "restart_service",
    reach: onRow(/^api/, () => panelClick(/^Restart/)),
  },
  {
    name: "Stop clicked in the Actions panel",
    command: "stop_service",
    reach: onRow(/^api/, () => panelClick(/^Stop/)),
  },
  {
    name: "Restart reached by the arrows in the Actions panel",
    command: "restart_service",
    reach: onRow(/^api/, () => panelArrows("Restart")),
  },
  {
    name: "Stop typed in the Actions panel",
    command: "stop_service",
    reach: onRow(/^api/, () => panelTyped("stop")),
  },
  {
    name: "Mark as Seen clicked in the Actions panel",
    command: "mark_seen",
    reach: onRow(/^worker/, () => panelClick(/^Mark as Seen/)),
  },
  {
    name: "Release Worktree… typed in the Actions panel",
    command: "preview_release",
    reach: async () => {
      await openWorktreeScreen();
      return () => panelTyped("release");
    },
  },
  {
    name: "the Delete button of the Orphans",
    command: "delete_orphans",
    reach: async () => {
      await menuBar("orphans");
      return async () => {
        await click(button(center(), /^Delete/));
        const sheet = screen.queryByRole("dialog");
        if (sheet !== null) {
          await click(button(sheet, /^Delete/));
        }
      };
    },
  },
  {
    name: "⌘⌫ on the Orphans",
    command: "delete_orphans",
    reach: async () => {
      await menuBar("orphans");
      return async () => {
        await key("Backspace", { metaKey: true });
        const sheet = screen.queryByRole("dialog");
        if (sheet !== null) {
          await click(button(sheet, /^Delete/));
        }
      };
    },
  },
  {
    name: "the confirmation of a deletion, open before the outage",
    command: "delete_orphans",
    inSheet: true,
    reach: async () => {
      await menuBar("orphans");
      await click(button(center(), /^Delete/));
      return () => click(button(screen.getByRole("dialog"), /^Delete/));
    },
  },
];

/** Renders the window on an answer of the Daemon. */
async function open(): Promise<Call[]> {
  const calls = rust();
  render(<App store={createDaemonStore()} />);
  await screen.findByRole("navigation", { name: "Worktrees" });
  return calls;
}

describe("while the Daemon does not answer", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    clearMocks();
  });

  it.each(surfaces)("sends nothing from $name, and says so", async ({ command, reach, inSheet }) => {
    const calls = await open();
    const gesture = await reach(calls);
    calls.length = 0;
    await tick(unanswered);

    await gesture();

    expect(sent(calls)).toEqual([]);
    expect(screen.getByText(NOTHING_SENT)).toBeInTheDocument();
    if (inSheet !== true) {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }

    // The same gesture sends once the Daemon answers again, so the silence above was the outage's.
    await tick(answered);
    await gesture();
    expect(sent(calls)).toContain(command);
  });

  // A context menu shown before the outage stays open over the screen that takes the whole window.
  it.each(surfaces.filter(({ outlives }) => outlives === true))(
    "still sends nothing from $name once the blocking screen is up",
    async ({ command, reach }) => {
      const calls = await open();
      const gesture = await reach(calls);
      calls.length = 0;
      vi.useFakeTimers();
      await tick(unanswered);
      await act(async () => {
        vi.advanceTimersByTime(31_000);
      });
      expect(screen.getByRole("heading", { name: "The Daemon did not answer" })).toBeInTheDocument();

      await gesture();

      expect(sent(calls)).toEqual([]);
      expect(screen.getByText(NOTHING_SENT)).toBeInTheDocument();

      await tick(answered);
      await gesture();
      expect(sent(calls)).toContain(command);
    },
  );

  // Each of these takes the whole window at once, a context menu shown before stays open over it.
  describe.each(screensAtOnce)("on the screen of $name", ({ update, heading, refusal }) => {
    it.each(surfaces.filter(({ outlives }) => outlives === true))(
      "sends nothing from $name, and says why",
      async ({ command, reach }) => {
        const calls = await open();
        const gesture = await reach(calls);
        calls.length = 0;
        await tick(update);
        expect(screen.getByRole("heading", { name: heading })).toBeInTheDocument();

        await gesture();

        expect(sent(calls)).toEqual([]);
        expect(screen.getByText(refusal)).toBeInTheDocument();

        await tick(answered);
        await gesture();
        expect(sent(calls)).toContain(command);
      },
    );
  });

  // A Daemon that answered badly is only blocking once the outage has lasted long enough.
  describe.each(answeredBadly)("on the screen that follows $name", ({ update }) => {
    it.each(surfaces.filter(({ outlives }) => outlives === true))(
      "sends nothing from $name, and says why",
      async ({ command, reach }) => {
        const calls = await open();
        const gesture = await reach(calls);
        calls.length = 0;
        vi.useFakeTimers();
        await tick(update);
        await act(async () => {
          vi.advanceTimersByTime(31_000);
        });
        expect(
          screen.getByRole("heading", { name: "The Daemon answered with an error" }),
        ).toBeInTheDocument();

        await gesture();

        expect(sent(calls)).toEqual([]);
        expect(screen.getByText("The Daemon answered with an error, nothing was sent")).toBeInTheDocument();

        await tick(answered);
        await gesture();
        expect(sent(calls)).toContain(command);
      },
    );
  });

  it("sends nothing once the Daemon closes the connection before it answers", async () => {
    const calls = await open();
    await pickRow(/^api/);
    await tick(closed);

    await click(button(drawer(), "Stop api"));

    expect(sent(calls)).toEqual([]);
    expect(screen.getByText(NOTHING_SENT)).toBeInTheDocument();
  });

  it.each(answeredBadly)(
    "holds nothing back after $name, which the Daemon did answer",
    async ({ update }) => {
      const calls = await open();
      await pickRow(/^api/);
      await tick(update);

      await click(button(drawer(), "Stop api"));

      expect(sent(calls)).toEqual(["stop_service"]);
      expect(screen.queryByText(NOTHING_SENT)).not.toBeInTheDocument();
      const told = lastArgs<{ context: MenuContext }>(calls, "set_menu_context").context;
      expect(told).toMatchObject({ restart: true, stop: true });
    },
  );

  it("says it as a warning, without the check mark of what was done", async () => {
    await open();
    await pickRow(/^api/);
    await tick(unanswered);

    await click(button(drawer(), "Stop api"));

    const toast = screen.getByText(NOTHING_SENT);
    expect(toast).toHaveClass("toast", "toast-warning");
    expect(toast.querySelector('[data-glyph="warning"]')).toBeInTheDocument();
    expect(toast.querySelector('[data-icon="check"]')).not.toBeInTheDocument();
  });

  it("tells the menu bar that Restart, Stop and Mark as Seen have nothing to act on", async () => {
    const calls = await open();
    const told = (): MenuContext => lastArgs<{ context: MenuContext }>(calls, "set_menu_context").context;

    await pickRow(/^api/);
    expect(told()).toMatchObject({ restart: true, stop: true });
    await tick(unanswered);
    expect(told()).toMatchObject({ restart: false, stop: false });
    // What only reads or copies stays.
    expect(told()).toMatchObject({ port: 18731, worktree: PATH, find: true });

    await tick(answered);
    await click(within(center()).getAllByRole("button", { name: /^worker/ })[0]!);
    expect(told()).toMatchObject({ mark_seen: true });
    await tick(unanswered);
    expect(told()).toMatchObject({ mark_seen: false });
  });
});
