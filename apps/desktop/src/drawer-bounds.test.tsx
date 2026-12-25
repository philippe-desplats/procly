import { readFileSync } from "node:fs";
import { join } from "node:path";

import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { Channel } from "@tauri-apps/api/core";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import recorded from "./fixtures/status.json";
import type { Response } from "./protocol/Response";
import type { StatusReport } from "./protocol/StatusReport";

/**
 * jsdom lays nothing out, so it cannot measure how tall the output is. What it can do is apply the real stylesheet to
 * the real drawer and read the computed style of every box between the output and the drawer, which is where the height
 * of the output is bounded.
 */
// Vitest hands an empty string for a stylesheet imported as text, so the file is read, from the root of the project.
const css = readFileSync(join(process.cwd(), "src", "styles.css"), "utf8");

const status = recorded as unknown as StatusReport & { response: "status" };
const LINES = 400;

let style: HTMLStyleElement;

beforeAll(() => {
  expect(css).toContain(".output-box");
  style = document.createElement("style");
  style.textContent = css;
  document.head.append(style);
});

afterAll(() => {
  style.remove();
});

afterEach(() => {
  cleanup();
  clearMocks();
});

/** The open drawer on the `api` Service, following an output of 400 lines. */
async function openLongOutput(): Promise<HTMLElement> {
  const update: Update = {
    at_ms: Date.UTC(2026, 10, 5, 19, 35, 0),
    response: status,
    needs_you: [],
    seen: [],
  };
  let channel: Channel<Response> | null = null;
  mockIPC(
    (command, payload) => {
      const args = (payload ?? {}) as Record<string, unknown>;
      switch (command) {
        case "last_update":
          return update;
        case "follow_logs":
          channel = args["onOutput"] as Channel<Response>;
          return new Promise<void>(() => undefined);
        case "refresh":
        case "stop_follow":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  render(<App store={createDaemonStore()} />);
  await screen.findByRole("heading", { name: "Overview" });
  fireEvent.click(screen.getByRole("button", { name: /^api/ }));
  fireEvent.click(screen.getByRole("button", { name: "Show Output" }));
  await waitFor(() => {
    expect(channel).not.toBeNull();
  });
  const output = Array.from({ length: LINES }, (_, index) => `chatty line ${String(index)}`).join("\n");
  await act(async () => {
    (channel as unknown as Channel<Response>).onmessage({ response: "logs", output: `${output}\n` });
    await Promise.resolve();
  });
  const drawer = screen.getByRole("region", { name: "Output" });
  await within(drawer).findByText(`chatty line ${String(LINES - 1)}`);
  return drawer;
}

const computed = (element: Element) => getComputedStyle(element);

/** The box the output scrolls in, and the body of the drawer that holds it. */
function boxesOf(drawer: HTMLElement): { output: HTMLElement; box: HTMLElement; body: HTMLElement } {
  const output = within(drawer).getByRole("log", { name: "Output" });
  const box = output.parentElement as HTMLElement;
  return { output, box, body: box.parentElement as HTMLElement };
}

/**
 * Why this proves the output is bounded. The height of a column of flex items is the sum of what its items ask for, and
 * a `pre` in the flow asks for the height of its text. The output is therefore bounded by 2 things together, read here
 * from the computed style of the real boxes:
 * - the `pre` is out of flow (`position: absolute`) inside its box, so no number of lines can make anything taller,
 * - the box that holds it asks for 0 px plus a floor (`flex-basis: 0px`, `min-height`), grows into what is left, and
 *   scrolls the `pre` (`overflow: auto`).
 * Putting the `pre` back in the flow, or giving its box a content-sized basis, fails one of the assertions below.
 */
describe("the output of a Service in the drawer", () => {
  it("is out of the flow and scrolls inside a box that never goes under 2 lines and grows into what is left", async () => {
    const { output, box } = boxesOf(await openLongOutput());

    expect(computed(output).position).toBe("absolute");
    expect(computed(output).overflow).toBe("auto");
    expect(computed(box).position).toBe("relative");
    expect(computed(box).flexBasis).toBe("0px");
    expect(computed(box).flexGrow).toBe("1");
    expect(computed(box).minHeight).toBe("48px");
  });

  it("sits in a body that never makes the drawer taller", async () => {
    const drawer = await openLongOutput();
    const { body } = boxesOf(drawer);

    expect(body.parentElement).toBe(drawer);
    for (const column of [drawer, body]) {
      expect(computed(column).display).toBe("flex");
      expect(computed(column).flexDirection).toBe("column");
    }
    expect(computed(body).minHeight).toMatch(/^0(px)?$/);
    expect(computed(body).flexGrow).toBe("1");
  });

  it("keeps its box whole in the body, so that the line Follow scrolls to is in view however low the drawer is", async () => {
    const drawer = await openLongOutput();
    fireEvent.click(within(drawer).getByRole("button", { name: "Find" }));
    const { box, body } = boxesOf(drawer);

    // The body never scrolls: what is under its bottom edge would be out of view, the last line first.
    expect(computed(body).overflow).toBe("hidden");
    expect(computed(box).flexShrink).toBe("0");
    expect(body.lastElementChild).toBe(box);
    // The header is what gives its height, and scrolls. The line of Find keeps its own.
    const header = within(drawer).getByRole("region", { name: "Selection" });
    expect(header.parentElement).toBe(body);
    expect(computed(header).flexShrink).toBe("1");
    expect(computed(header).minHeight).toMatch(/^0(px)?$/);
    expect(computed(header).overflowY).toBe("auto");
    const others = [...body.children].filter((part) => part !== header && part !== box);
    expect(others).toHaveLength(1);
    expect(computed(others[0] as Element).flexShrink).toBe("0");
  });

  it("stays bounded with Find revealed and Wrap on", async () => {
    const drawer = await openLongOutput();

    fireEvent.click(within(drawer).getByRole("button", { name: "Find" }));
    fireEvent.click(within(drawer).getByRole("button", { name: "Wrap" }));

    const { output, box } = boxesOf(drawer);
    expect(output).toHaveClass("wrap");
    expect(within(drawer).getByRole("searchbox", { name: "Find in output" })).toBeInTheDocument();
    expect(computed(output).position).toBe("absolute");
    expect(computed(box).flexBasis).toBe("0px");
    expect(computed(box).minHeight).toBe("48px");
  });

  it("leaves nothing but the bar of a collapsed drawer, though its body lays itself out as a column", async () => {
    const drawer = await openLongOutput();
    const { body } = boxesOf(drawer);

    fireEvent.click(within(drawer).getByRole("button", { name: "Hide Output" }));

    expect(computed(body).display).toBe("none");
    expect(computed(drawer).height).toBe("38px");
  });
});
