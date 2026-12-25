// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const folder = new URL("./", import.meta.url);
const sources = readdirSync(folder)
  .filter((name) => /\.tsx?$/.test(name) && !name.includes(".test."))
  .map((name) => ({ name, text: readFileSync(new URL(name, folder), "utf8") }));

/** The files that write `form`, once for each time they write it. */
function writtenIn(form: RegExp): string[] {
  return sources.flatMap(({ name, text }) => [...text.matchAll(form)].map(() => name));
}

/** A helper the window has one of, by the form its body takes, with the ways the form can be written. */
const HELPERS = [
  {
    helper: "the selector of the button that picks an item",
    form: /\[data-picker\]/g,
    home: "selectable.tsx",
    samples: [`const PICKERS = "[data-picker]";`, `const PICKED = '[data-picker][aria-pressed="true"]';`],
  },
  {
    helper: "what names a Foreign process",
    form: /\.kind === "process"\s*\?\s*[\w.]+\.command\s*:\s*[\w.]+\.name\b/g,
    home: "Rows.tsx",
    samples: [
      `process.kind === "process" ? process.command : process.name,`,
      `return item.process.kind === "process"\n  ? item.process.command\n  : item.process.name;`,
    ],
  },
  {
    helper: "what names the item picked",
    form: /case "compose":\s*return \w+\.container\.service;/g,
    home: "selection.ts",
    samples: [
      `case "compose":\n      return item.container.service;`,
      `case "compose": return selected.container.service;`,
    ],
  },
];

describe("the helpers of the window", () => {
  it.each(HELPERS)("has one of $helper, which the others use", ({ form, home, samples }) => {
    for (const sample of samples) {
      expect(sample.match(form), sample).toHaveLength(1);
    }
    expect(writtenIn(form)).toEqual([home]);
  });
});
