import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { APP_VERSION } from "./app-version";
import { createDaemonStore, type Failure, type Update } from "./daemon";
import machine from "./fixtures/doctor.json";
import gc from "./fixtures/gc.json";
import recorded from "./fixtures/status.json";
import type { Response } from "./protocol/Response";

const status: Response = recorded as Response;

const AT = Date.UTC(2026, 10, 5, 19, 35, 0);

const NOT_RUNNING: Failure = {
  kind: "unreachable",
  message: "the daemon did not answer on /p/state/procly.sock",
};

function mismatch(daemon: number, app = 22): Failure {
  return {
    kind: "protocol_mismatch",
    message: `protocol version ${daemon} is not supported, this procly speaks version ${app}`,
    daemon_protocol: daemon,
    app_protocol: app,
  };
}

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

/** The 3 parts of the 3-pane shell, which a Daemon that cannot be read leaves nothing to put in. */
function expectNoShell(): void {
  expect(screen.queryByRole("navigation", { name: "Worktrees" })).not.toBeInTheDocument();
  expect(screen.queryByRole("contentinfo", { name: "Action bar" })).not.toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Output" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Refresh" })).not.toBeInTheDocument();
  expect(screen.queryByText(/^Updated /)).not.toBeInTheDocument();
}

/** The brand mark and the title of a full-window state screen, in the one centered column. */
function expectCenteredScreen(title: string): void {
  const column = screen.getByRole("main");
  expect(column).toHaveClass("state-screen");
  expect(within(column).getByRole("img", { name: "Procly" })).toBeInTheDocument();
  expect(within(column).getByRole("heading", { name: title })).toBeInTheDocument();
}

function answered(at = AT): Update {
  return { at_ms: at, response: status, needs_you: [], seen: [] };
}

function failed(failure: Failure): Update {
  return { at_ms: AT, failure, needs_you: [], seen: [] };
}

/**
 * Plays the Rust side. `last` is what the poller already answered, `handlers` answer the commands of the lifecycle,
 * and every command the window sends is kept, with its arguments.
 */
function rust(last: Update | null, handlers: Record<string, () => unknown> = {}): string[] {
  const commands: string[] = [];
  mockIPC(
    (command) => {
      commands.push(command);
      if (command === "last_update") {
        return last;
      }
      const handler = handlers[command];
      return handler === undefined ? Promise.reject(new Error(`unexpected command ${command}`)) : handler();
    },
    { shouldMockEvents: true },
  );
  return commands;
}

/** The icon of the button named `name`, `null` when it draws none. */
function iconOf(name: string): string | null {
  return screen.getByRole("button", { name }).querySelector(".fact-icon")?.getAttribute("data-icon") ?? null;
}

async function tick(update: Update): Promise<void> {
  await act(async () => {
    await emit("daemon-update", update);
  });
}

describe("a Daemon that does not answer well", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  const UNREADABLE: Failure = { kind: "decode", message: "unreadable answer from the daemon" };

  it("takes the whole window, with the brand mark, the title and why, and no sidebar, toolbar or drawer", async () => {
    rust(failed(UNREADABLE));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon answered with an error" });
    expectCenteredScreen("The Daemon answered with an error");
    expectNoShell();
    expect(screen.getByText("unreadable answer from the daemon")).toBeInTheDocument();
  });

  it("keeps the Daemon release with the time of the last Status that answered, and no quiet glyph", async () => {
    rust(answered(), { doctor: () => machine, list_orphans: () => gc });
    render(<App store={createDaemonStore()} />);
    await within(await screen.findByRole("contentinfo", { name: "Action bar" })).findByText("Daemon 0.5.0");

    vi.useFakeTimers();
    await tick({ ...failed(UNREADABLE), at_ms: AT + 60_000 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    vi.useRealTimers();

    const column = await screen.findByRole("main");
    expect(within(column).getByText("Daemon 0.5.0, updated at 19:35:00")).toBeInTheDocument();
    // The quiet glyph says the Daemon answers, which it no longer does, and the bar that holds it is gone.
    expect(column.querySelector('[data-glyph="healthy"]')).toBeNull();
    expect(screen.queryByRole("contentinfo")).not.toBeInTheDocument();
  });

  it("names no time at all when no Status ever answered", async () => {
    rust(failed(UNREADABLE));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon answered with an error" });
    expect(screen.queryByText(/updated at/)).not.toBeInTheDocument();
  });
});

const UNANSWERED: Failure = {
  kind: "no_response",
  message: "the daemon closed the connection without answering",
};

describe("a Daemon that stops answering", () => {
  afterEach(() => {
    vi.useRealTimers();
    cleanup();
    clearMocks();
  });

  /** A window showing a Status, then the clock of the test in place of the real one. */
  async function answering(handlers: Record<string, () => unknown> = {}): Promise<string[]> {
    const commands = rust(answered(), { doctor: () => machine, list_orphans: () => gc, ...handlers });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("region", { name: "Overview" });
    vi.useFakeTimers();
    return commands;
  }

  async function wait(seconds: number): Promise<void> {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(seconds * 1000);
    });
  }

  it("says so in a banner and keeps the last state on screen", async () => {
    await answering();

    await tick({ ...failed(UNANSWERED), at_ms: AT + 2000 });
    await wait(4);

    expect(screen.getByRole("alert")).toHaveTextContent("The Daemon did not answer");
    expect(
      screen.getByText(/the daemon closed the connection without answering\. Last Status at 19:35:00\./),
    ).toHaveTextContent("for 4 s");
    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Worktrees" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "The Daemon did not answer" })).not.toBeInTheDocument();
  });

  it("says so as well of a Status that was given up on a silent Daemon", async () => {
    await answering();

    await tick({
      ...failed({ kind: "connection", message: "lost the connection to the daemon on /p/procly.sock" }),
      at_ms: AT + 8000,
    });

    expect(screen.getByRole("alert")).toHaveTextContent("The Daemon did not answer");
    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "The Daemon is not running" })).not.toBeInTheDocument();
  });

  it("takes the whole window once the outage has lasted 30 s, and not before", async () => {
    await answering();
    await tick(failed(UNANSWERED));

    await wait(29);
    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    // Another failure does not start the count again.
    await tick({ ...failed(UNANSWERED), at_ms: AT + 29_000 });
    await wait(1);

    expect(screen.getByRole("heading", { name: "The Daemon did not answer" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Overview" })).not.toBeInTheDocument();
    expectNoShell();
  });

  it("drops the banner on the next Status, and counts a new outage from its start", async () => {
    await answering();
    await tick(failed(UNANSWERED));
    await wait(20);

    await tick(answered(AT + 20_000));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    await tick(failed(UNANSWERED));
    await wait(20);
    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toBeInTheDocument();
  });

  it("shows the banner again after an outage that ended behind the blocking screen", async () => {
    await answering();
    await tick(failed(UNANSWERED));
    await wait(30);
    await tick(answered(AT + 31_000));

    await tick(failed(UNANSWERED));

    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.getByRole("alert").parentElement).toHaveTextContent("for 0 s");
  });

  it("asks for a tick from the banner", async () => {
    const commands = await answering({ refresh: () => undefined });
    await tick(failed(UNANSWERED));
    commands.length = 0;

    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));

    expect(commands).toEqual(["refresh"]);
  });

  it("scans no Orphans on a Refresh while it does not answer, since the scan asks the Daemon", async () => {
    const commands = await answering({ refresh: () => undefined });
    await tick(failed(UNANSWERED));
    commands.length = 0;

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));

    expect(commands).toContain("refresh");
    expect(commands).not.toContain("list_orphans");
  });

  it("keeps the bar with the last Status, without the quiet glyph that says the Daemon answers", async () => {
    await answering();
    const bar = screen.getByRole("contentinfo", { name: "Action bar" });
    expect(bar.querySelector('[data-glyph="healthy"]')).not.toBeNull();

    await tick({ ...failed(UNANSWERED), at_ms: AT + 2000 });

    expect(bar).toHaveTextContent("Daemon 0.5.0");
    expect(bar).toHaveTextContent("Status read at 19:35:00");
    expect(bar.querySelector('[data-glyph="healthy"]')).toBeNull();

    await tick(answered(AT + 4000));
    expect(bar.querySelector('[data-glyph="healthy"]')).not.toBeNull();
  });

  it("keeps no state across a Daemon that stopped running", async () => {
    await answering({ doctor: () => machine });
    await tick(failed(UNANSWERED));

    await tick(failed(NOT_RUNNING));
    expect(screen.getByRole("heading", { name: "The Daemon is not running" })).toBeInTheDocument();

    await tick(failed(UNANSWERED));
    expect(screen.getByRole("heading", { name: "The Daemon did not answer" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Overview" })).not.toBeInTheDocument();
  });

  it("gives Try Again the focus on the blocking screen, and runs it on an Enter nothing takes", async () => {
    const commands = rust(failed(UNANSWERED), { refresh: () => undefined });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("heading", { name: "The Daemon did not answer" });
    const again = screen.getByRole("button", { name: "Try Again" });

    expect(again).toHaveFocus();
    expect(iconOf("Try Again")).toBe("refresh");

    again.blur();
    fireEvent.keyDown(document.body, { key: "Enter" });

    expect(commands).toEqual(["last_update", "refresh"]);
  });

  it("lets the window be dragged by the words of the banner", async () => {
    await answering();
    await tick(failed(UNANSWERED));

    const banner = screen.getByRole("alert").closest(".outage-banner") as HTMLElement;

    expect(banner).toHaveAttribute("data-tauri-drag-region");
    for (const words of banner.querySelectorAll("p, p b")) {
      expect(words).toHaveAttribute("data-tauri-drag-region");
    }
    expect(within(banner).getByRole("button")).not.toHaveAttribute("data-tauri-drag-region");
    expect(iconOf("Try Again")).toBe("refresh");
  });

  it("asks for a tick from the blocking screen, and says that Services may still run", async () => {
    const commands = rust(failed(UNANSWERED), { refresh: () => undefined });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("heading", { name: "The Daemon did not answer" });

    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));

    expect(commands).toEqual(["last_update", "refresh"]);
    expect(screen.getByText(/Its Services may still run/)).toBeInTheDocument();
  });

  it("says that Try Again waits, and asks once, until the next answer", async () => {
    const commands = rust(failed(UNANSWERED), { refresh: () => undefined });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("heading", { name: "The Daemon did not answer" });

    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));

    const waiting = screen.getByRole("button", { name: "Waiting for an answer…" });
    expect(waiting).toBeDisabled();
    expect(waiting).toHaveAttribute("aria-busy", "true");
    fireEvent.click(waiting);
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(commands).toEqual(["last_update", "refresh"]);

    await tick({ ...failed(UNANSWERED), at_ms: AT + 8000 });

    const again = screen.getByRole("button", { name: "Try Again" });
    expect(again).toBeEnabled();
    expect(again).toHaveFocus();
  });

  it("says that Try Again waits on the banner too, past the blocking screen that replaces it", async () => {
    await answering({ refresh: () => undefined });
    await tick(failed(UNANSWERED));

    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(screen.getByRole("button", { name: "Waiting for an answer…" })).toBeDisabled();

    await wait(30);

    expect(screen.getByRole("heading", { name: "The Daemon did not answer" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Waiting for an answer…" })).toBeDisabled();
  });

  it("offers Try Again once more when the refresh could not be asked", async () => {
    rust(failed(UNANSWERED), { refresh: () => Promise.reject(new Error("no window to answer")) });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("heading", { name: "The Daemon did not answer" });

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    });

    expect(screen.getByRole("button", { name: "Try Again" })).toBeEnabled();
  });

  it.each([
    ["an error", { at_ms: AT, response: { response: "error", message: "cannot list the Worktrees" } }],
    [
      "an unreadable answer",
      { at_ms: AT, failure: { kind: "decode", message: "cannot list the Worktrees" } },
    ],
  ] as const)("names %s, not a silence, in the banner and on the screen that follows", async (_name, bad) => {
    await answering();

    await tick({ ...bad, needs_you: [], seen: [] } as Update);

    expect(screen.getByRole("alert")).toHaveTextContent("The Daemon answered with an error");
    expect(screen.getByText(/cannot list the Worktrees/)).toBeInTheDocument();

    await wait(30);

    expect(screen.getByRole("heading", { name: "The Daemon answered with an error" })).toBeInTheDocument();
  });
});

describe("a Daemon that does not run", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("offers to start it and the command to install the Session unit, and starts nothing by itself", async () => {
    const commands = rust(failed(NOT_RUNNING));

    render(<App store={createDaemonStore()} />);

    expect(await screen.findByRole("heading", { name: "The Daemon is not running" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start the Daemon" })).toBeEnabled();
    expect(iconOf("Start the Daemon")).toBe("play");
    expect(screen.getByText("procly unit install")).toBeInTheDocument();
    // Doctor ran on entering the state, which starts nothing.
    expect(commands).toEqual(["last_update", "doctor"]);
  });

  it("explains what starting the Daemon does and that the window follows, as the mockup words it", async () => {
    rust(failed(NOT_RUNNING));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon is not running" });
    expect(
      screen.getByText(
        "Procly shows nothing until it runs. Starting it takes back the Services a previous Daemon left running. This window updates by itself once the Daemon runs, also when you start it from a terminal.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("To start it with your session instead")).toBeInTheDocument();
  });

  it("takes the whole window, with the brand mark and the title, and no sidebar, toolbar or drawer", async () => {
    rust(failed(NOT_RUNNING));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon is not running" });
    expectCenteredScreen("The Daemon is not running");
    expectNoShell();
    expect(screen.getByRole("button", { name: "Start the Daemon" })).toHaveClass("brand");
    expect(screen.getByRole("region", { name: "Checks without the Daemon" })).toBeInTheDocument();
  });

  it("copies exactly the command it shows", async () => {
    rust(failed(NOT_RUNNING));
    const written = clipboard();
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Copy" }));

    expect(written).toEqual(["procly unit install"]);
  });

  it("starts the Daemon when the developer asks, and the window recovers on the answer that follows", async () => {
    const commands = rust(failed(NOT_RUNNING), { start_daemon: () => undefined });
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Start the Daemon" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(commands).toEqual(["last_update", "doctor", "start_daemon"]);

    await tick(answered());
    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "The Daemon is not running" })).not.toBeInTheDocument();
  });

  it("shows why the Daemon could not be started, and lets the developer try again", async () => {
    rust(failed(NOT_RUNNING), {
      start_daemon: () =>
        Promise.reject({
          kind: "start_daemon",
          message: "cannot start the daemon with /p/app/procly daemon",
        }),
    });
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Start the Daemon" }));

    expect(await screen.findByText("cannot start the daemon with /p/app/procly daemon")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start the Daemon" })).toBeEnabled();
  });

  it("focuses Start the Daemon, so that Enter starts it", async () => {
    rust(failed(NOT_RUNNING), { doctor: () => machine });

    render(<App store={createDaemonStore()} />);

    expect(await screen.findByRole("button", { name: "Start the Daemon" })).toHaveFocus();
  });

  it("starts the Daemon on Enter once, also when the focus was lost, and shows Starting… busy", async () => {
    const commands = rust(failed(NOT_RUNNING), {
      doctor: () => machine,
      start_daemon: () => new Promise(() => undefined),
    });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("button", { name: "Start the Daemon" });
    commands.length = 0;

    fireEvent.keyDown(document.body, { key: "Enter" });
    fireEvent.keyDown(document.body, { key: "Enter" });

    const starting = screen.getByRole("button", { name: "Starting…" });
    expect(starting).toBeDisabled();
    expect(starting).toHaveAttribute("aria-busy", "true");
    // The `↵` goes while nothing answers it.
    expect(starting).not.toHaveClass("enter-hint");
    fireEvent.click(starting);
    expect(commands).toEqual(["start_daemon"]);
  });

  it("leaves Enter to another button, and to a modified or held key", async () => {
    const commands = rust(failed(NOT_RUNNING), { doctor: () => machine });
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("button", { name: "Start the Daemon" });
    commands.length = 0;

    // The first Copy is the one of the Session unit, the checks under it have theirs.
    const copy = screen.getAllByRole("button", { name: "Copy" })[0] as HTMLElement;
    fireEvent.keyDown(copy, { key: "Enter" });
    fireEvent.keyDown(document.body, { key: "Enter", metaKey: true });
    fireEvent.keyDown(document.body, { key: "Enter", ctrlKey: true });
    fireEvent.keyDown(document.body, { key: "Enter", altKey: true });
    fireEvent.keyDown(document.body, { key: "Enter", shiftKey: true });
    fireEvent.keyDown(document.body, { key: "Enter", repeat: true });
    fireEvent.keyDown(document.body, { key: "a" });

    expect(commands).toEqual([]);
  });

  it("says that the Daemon did not start, with the error, and gives the focus back to the button", async () => {
    rust(failed(NOT_RUNNING), {
      doctor: () => machine,
      start_daemon: () => Promise.reject({ kind: "start_daemon", message: "cannot start the daemon" }),
    });
    render(<App store={createDaemonStore()} />);
    const button = await screen.findByRole("button", { name: "Start the Daemon" });
    button.blur();

    fireEvent.keyDown(document.body, { key: "Enter" });

    expect(await screen.findByRole("heading", { name: "The Daemon did not start" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("cannot start the daemon");
    expect(screen.getByRole("button", { name: "Start the Daemon" })).toHaveFocus();
  });

  it("follows the Daemon down when it is stopped from the CLI, and back once it runs again", async () => {
    rust(answered());
    render(<App store={createDaemonStore()} />);
    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();

    await tick(failed(NOT_RUNNING));
    expect(await screen.findByRole("heading", { name: "The Daemon is not running" })).toBeInTheDocument();

    await tick(answered(AT + 5000));
    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "The Daemon is not running" })).not.toBeInTheDocument();
  });
});

describe("a Daemon of another protocol version", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("blocks on an older Daemon, naming both versions, and offers to restart it", async () => {
    rust(failed(mismatch(21)));

    render(<App store={createDaemonStore()} />);

    expect(
      await screen.findByRole("heading", { name: "The Daemon runs an older version" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/^It speaks protocol 21, this app is /)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restart the Daemon…" })).toBeEnabled();
    expect(iconOf("Restart the Daemon…")).toBe("restart");
  });

  it("explains an older Daemon, what a restart costs and what comes back, as the mockup words it", async () => {
    rust(failed(mismatch(21)));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon runs an older version" });
    expect(
      screen.getByText(
        `It speaks protocol 21, this app is ${APP_VERSION} and speaks 22. They speak different protocol versions, so the app cannot read anything from it.`,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Restarting it stops every Service and Job of every Repository."),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        `Services come back once your agents or you run procly up again. Jobs do not come back. The new Daemon runs ${APP_VERSION}, the release this app ships.`,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Or stop it yourself from a terminal")).toBeInTheDocument();
    expect(
      screen.getByText("This window then offers Start the Daemon, on the new version."),
    ).toBeInTheDocument();
  });

  it("names the release the new Daemon runs inside the box of an older Daemon", async () => {
    rust(failed(mismatch(21)));

    render(<App store={createDaemonStore()} />);

    const warning = (
      await screen.findByText("Restarting it stops every Service and Job of every Repository.")
    ).closest(".state-warning");
    expect(warning).toHaveTextContent(`The new Daemon runs ${APP_VERSION}`);
  });

  it("explains a newer Daemon, why the app offers no restart and how to update it, as the mockup words it", async () => {
    rust(failed(mismatch(23)));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon runs a newer version" });
    expect(
      screen.getByText(
        `It speaks protocol 23, this app is ${APP_VERSION} and speaks 22. They speak different protocol versions, so the app cannot read anything from it. Restarting the Daemon from here would replace it with an older one, so the app does not offer it.`,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Update the app to match")).toBeInTheDocument();
  });

  it("takes the whole window on an older Daemon, with the brand mark and the title", async () => {
    rust(failed(mismatch(21)));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon runs an older version" });
    expectCenteredScreen("The Daemon runs an older version");
    expectNoShell();
  });

  it("takes the whole window on a newer Daemon, with the brand mark and the title", async () => {
    rust(failed(mismatch(23)));

    render(<App store={createDaemonStore()} />);

    await screen.findByRole("heading", { name: "The Daemon runs a newer version" });
    expectCenteredScreen("The Daemon runs a newer version");
    expectNoShell();
  });

  it("warns on the screen of an older Daemon what a restart stops, before any sheet opens", async () => {
    rust(failed(mismatch(21)));

    render(<App store={createDaemonStore()} />);

    const warning = await screen.findByText("Restarting it stops every Service and Job of every Repository.");
    expect(warning).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows the command that stops an older Daemon on the screen, and copies exactly that", async () => {
    rust(failed(mismatch(21)));
    const written = clipboard();
    render(<App store={createDaemonStore()} />);

    expect(await screen.findByText("procly daemon stop")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));

    expect(written).toEqual(["procly daemon stop"]);
  });

  it("shows the command that updates the app on a newer Daemon, and copies exactly that", async () => {
    rust(failed(mismatch(23)));
    const written = clipboard();
    render(<App store={createDaemonStore()} />);

    expect(await screen.findByText("brew upgrade --cask procly")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));

    expect(written).toEqual(["brew upgrade --cask procly"]);
  });

  it("holds the checks that run without the Daemon outside the narrow column of the explanation", async () => {
    rust(failed(NOT_RUNNING));

    render(<App store={createDaemonStore()} />);

    const column = (await screen.findByRole("heading", { name: "The Daemon is not running" })).parentElement;
    const checks = screen.getByRole("region", { name: "Checks without the Daemon" });
    expect(column).toHaveClass("state-column");
    expect(column).not.toContainElement(checks);
    expect(screen.getByRole("main")).toContainElement(checks);
  });

  it("brings the shell back once the Daemon answers in the protocol of the app", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("heading", { name: "The Daemon runs an older version" });

    await tick(answered());

    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Worktrees" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Output" })).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "The Daemon runs an older version" }),
    ).not.toBeInTheDocument();
  });

  it("asks for an update of the app on a newer Daemon, and offers no restart", async () => {
    rust(failed(mismatch(23)));

    render(<App store={createDaemonStore()} />);

    expect(
      await screen.findByRole("heading", { name: "The Daemon runs a newer version" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/It speaks protocol 23, this app is/)).toBeInTheDocument();
    expect(screen.getByText("Update the app to match")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /restart/i })).not.toBeInTheDocument();
  });

  it("opens the sheet from a button that ends with an ellipsis", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    const opener = await screen.findByRole("button", { name: "Restart the Daemon…" });

    expect(opener).toHaveTextContent("Restart the Daemon…");
  });

  it("puts Cancel on the right, last and focused, and the button that restarts on its left", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));

    const sheet = await screen.findByRole("dialog", { name: "Restart the Daemon?" });
    const buttons = Array.from(sheet.querySelectorAll(".actions button"), (button) => button.textContent);
    expect(buttons).toEqual(["Restart the Daemon", "Cancel"]);
    expect(within(sheet).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("draws the restart as destructive, on the screen and in its sheet", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    const opener = await screen.findByRole("button", { name: "Restart the Daemon…" });
    expect(opener).toHaveClass("danger");
    fireEvent.click(opener);

    const sheet = await screen.findByRole("dialog");
    expect(within(sheet).getByRole("button", { name: "Restart the Daemon" })).toHaveClass("danger");
    expect(within(sheet).getByRole("button", { name: "Cancel" })).not.toHaveClass("danger");
  });

  it("says in the sheet that every Service and Job stops, and that Jobs do not come back", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));

    const sheet = within(await screen.findByRole("dialog"));
    expect(sheet.getByText("Every Service and Job stops, in every Worktree.")).toBeInTheDocument();
    expect(
      sheet.getByText(
        "Services come back once your agents or you run procly up again. Jobs do not come back.",
      ),
    ).toBeInTheDocument();
  });

  it("warns that every running Service will stop behind a sheet where Cancel is the default", async () => {
    const commands = rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));

    const sheet = await screen.findByRole("dialog", { name: "Restart the Daemon?" });
    expect(within(sheet).getByText(/every Service and Job stops/i)).toBeInTheDocument();
    expect(within(sheet).getByText("procly daemon stop")).toBeInTheDocument();
    const cancel = within(sheet).getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveClass("default");
    expect(within(sheet).getByRole("button", { name: "Restart the Daemon" })).not.toHaveClass("default");
    expect(commands).toEqual(["last_update"]);
  });

  it("shows the loss of a restart in red, and nothing else in the sheet", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));

    const sheet = within(await screen.findByRole("dialog", { name: "Restart the Daemon?" }));
    expect(sheet.getByText("Every Service and Job stops, in every Worktree.")).toHaveClass("loss");
    expect(sheet.getByText("This stops the Daemon, then starts the one this app embeds.")).not.toHaveClass(
      "loss",
    );
  });

  it("restarts nothing when the developer cancels, or presses Escape", async () => {
    const commands = rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Restart the Daemon…" }));
    fireEvent.keyDown(await screen.findByRole("dialog"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(commands).toEqual(["last_update"]);
  });

  it("gives the focus back to the button that opened the sheet", async () => {
    rust(failed(mismatch(21)));
    render(<App store={createDaemonStore()} />);
    const opener = await screen.findByRole("button", { name: "Restart the Daemon…" });
    opener.focus();
    fireEvent.click(opener);

    fireEvent.keyDown(await screen.findByRole("dialog"), { key: "Escape" });

    expect(opener).toHaveFocus();
  });

  it("gives the focus to Cancel when the restart fails", async () => {
    rust(failed(mismatch(21)), {
      restart_daemon: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }),
    });
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));
    const sheet = await screen.findByRole("dialog");

    await act(async () => {
      fireEvent.click(within(sheet).getByRole("button", { name: "Restart the Daemon" }));
    });

    expect(within(sheet).getByRole("alert")).toHaveTextContent("no Daemon answers");
    expect(within(sheet).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("restarts the Daemon once confirmed, and recovers on the answer that follows", async () => {
    const commands = rust(failed(mismatch(21)), { restart_daemon: () => undefined });
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));
    const sheet = await screen.findByRole("dialog");

    fireEvent.click(within(sheet).getByRole("button", { name: "Restart the Daemon" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(commands).toEqual(["last_update", "restart_daemon"]);

    await tick(answered());
    expect(await screen.findByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows the error of a stop that exits 125 and sends no start", async () => {
    const commands = rust(failed(mismatch(21)), {
      restart_daemon: () =>
        Promise.reject({
          kind: "daemon_stop",
          message: "procly: the Daemon (pid 4242) did not stop within 10 s",
        }),
    });
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Restart the Daemon…" }));
    const sheet = await screen.findByRole("dialog");

    fireEvent.click(within(sheet).getByRole("button", { name: "Restart the Daemon" }));

    expect(
      await screen.findByText("procly: the Daemon (pid 4242) did not stop within 10 s"),
    ).toBeInTheDocument();
    expect(commands).toEqual(["last_update", "restart_daemon"]);
    expect(commands).not.toContain("start_daemon");
  });
});
