import { describe, expect, it } from "vitest";

import { neighbour } from "./tile-grid";

/** An element laid out at `left` and `top`, 200 by 80. */
function at(left: number, top: number): HTMLElement {
  const element = document.createElement("button");
  element.getBoundingClientRect = () => new DOMRect(left, top, 200, 80);
  return element;
}

describe("the tile an arrow moves to", () => {
  // A scaled window lays the tops of 1 row a fraction of a pixel apart.
  it("takes tiles a fraction of a pixel apart as 1 row", () => {
    const from = at(0, 100);
    const beside = at(210, 100.5);
    const tiles = [from, beside];

    expect(neighbour(from, tiles, "ArrowRight")).toBe(beside);
    expect(neighbour(from, tiles, "ArrowDown")).toBeNull();
    expect(neighbour(beside, tiles, "ArrowUp")).toBeNull();
  });
});
