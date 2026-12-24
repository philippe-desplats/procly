/** The arrow keys that move across the tiles. */
export type Arrow = "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight";

export function isArrow(key: string): key is Arrow {
  return key === "ArrowUp" || key === "ArrowDown" || key === "ArrowLeft" || key === "ArrowRight";
}

function centre(box: DOMRect): number {
  return box.left + box.width / 2;
}

/** Whether 2 tiles sit on the same row, their tops closer than half a tile. */
function sameRow(a: DOMRect, b: DOMRect): boolean {
  return Math.abs(a.top - b.top) < a.height / 2;
}

/**
 * The tile an arrow key moves to from `from`, among `tiles`, as they are laid out on screen: left and right along the
 * row, up and down to the nearest row above or below, on the tile closest to the column. `null` at an edge.
 */
export function neighbour<T extends Element>(from: T, tiles: T[], arrow: Arrow): T | null {
  const start = from.getBoundingClientRect();
  const others = tiles
    .filter((tile) => tile !== from)
    .map((tile) => ({ tile, box: tile.getBoundingClientRect() }));
  if (arrow === "ArrowLeft" || arrow === "ArrowRight") {
    const side = arrow === "ArrowRight" ? 1 : -1;
    const along = others
      .filter(({ box }) => sameRow(start, box) && (box.left - start.left) * side > 0)
      .sort((a, b) => Math.abs(a.box.left - start.left) - Math.abs(b.box.left - start.left));
    return along[0]?.tile ?? null;
  }
  const way = arrow === "ArrowDown" ? 1 : -1;
  const beyond = others.filter(({ box }) => !sameRow(start, box) && (box.top - start.top) * way > 0);
  const nearest = beyond.sort((a, b) => Math.abs(a.box.top - start.top) - Math.abs(b.box.top - start.top))[0];
  if (nearest === undefined) {
    return null;
  }
  const row = beyond
    .filter(({ box }) => sameRow(nearest.box, box))
    .sort((a, b) => Math.abs(centre(a.box) - centre(start)) - Math.abs(centre(b.box) - centre(start)));
  return row[0]?.tile ?? null;
}
