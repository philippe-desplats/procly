import { readFileSync } from "node:fs";
import { join } from "node:path";

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import recorded from "./fixtures/status-tiles.json";
import type { Response } from "./protocol/Response";

/**
 * jsdom lays nothing out. What it can do is apply the real stylesheet and tell where the port pills of a tile are drawn:
 * laid over the end of its name line, or in the flow under its facts.
 */
const css = readFileSync(join(process.cwd(), "src", "styles.css"), "utf8");

let style: HTMLStyleElement;

beforeAll(() => {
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

/** The recorded answer, its Foreign process listening on `ports`. */
function listening(ports: number[]): Response {
  const status = recorded as Extract<Response, { response: "status" }>;
  return {
    ...status,
    repositories: status.repositories.map((repository) => ({
      ...repository,
      worktrees: repository.worktrees.map((worktree) => ({
        ...worktree,
        ...(worktree.foreign && {
          foreign: worktree.foreign.map((process) => ({ ...process, ports })),
        }),
      })),
    })),
  };
}

/** The tile of the Foreign process, on the Overview or on its Worktree. */
async function foreignTile(ports: number[], screenOf: "Overview" | "Worktree"): Promise<HTMLElement> {
  const update: Update = {
    at_ms: Date.UTC(2026, 10, 5, 19, 35, 0),
    response: listening(ports),
    needs_you: [],
    seen: [],
  };
  mockIPC((command) => (command === "last_update" ? update : new Promise<void>(() => undefined)), {
    shouldMockEvents: true,
  });
  render(<App store={createDaemonStore()} />);
  if (screenOf === "Worktree") {
    const [entry] = await screen.findAllByRole("button", { name: /^main\s*Main worktree/ });
    fireEvent.click(entry as HTMLElement);
  }
  const name = await within(screen.getByRole("main")).findByText("node server.js", {
    selector: ".tile-name",
  });
  return name.closest("li") as HTMLElement;
}

const computed = (element: Element | null, property: string): string =>
  getComputedStyle(element as Element).getPropertyValue(property);

describe.each(["Overview", "Worktree"] as const)("the port pills of a tile of the %s", (screenOf) => {
  it.each([2, 3, 6])("sit under its facts with %i ports, leaving its lines to the text", async (count) => {
    const ports = Array.from({ length: count }, (_, index) => 3000 + index);

    const tile = await foreignTile(ports, screenOf);

    const pills = ports.map((port) =>
      within(tile).getByRole("button", { name: `Copy port ${String(port)}` }),
    );
    const row = pills[0]?.parentElement ?? null;
    expect(computed(row, "position")).not.toBe("absolute");
    expect(computed(row, "display")).toBe("flex");
    expect(computed(row, "flex-wrap")).toBe("wrap");
    const facts = tile.querySelector(".tile-facts") as Element;
    expect(facts.compareDocumentPosition(row as Element) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    // The button leaves the pills their height in a tile stretched to the one beside it, rather than take it all.
    expect(computed(tile, "flex-direction")).toBe("column");
    expect(computed(tile.querySelector(".tile-select"), "height")).not.toBe("100%");
    // No room is kept at the end of the name line, so the name has its whole width.
    const line = tile.querySelector<HTMLElement>(".tile-line");
    expect(line?.style.getPropertyValue("--ports")).toBe("0");
    expect(within(tile).getByTitle("node server.js")).toHaveClass("tile-name");
  });

  it("stay at the end of the name line with 1 port, which keeps room for it", async () => {
    const tile = await foreignTile([3000], screenOf);

    const pill = within(tile).getByRole("button", { name: "Copy port 3000" });
    expect(computed(pill.parentElement, "position")).toBe("absolute");
    expect(tile.querySelector<HTMLElement>(".tile-line")?.style.getPropertyValue("--ports")).toBe("1");
  });
});
