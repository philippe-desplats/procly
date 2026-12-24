import "@testing-library/jest-dom/vitest";

// The absolute times the window shows are read in this zone, so that a test says the same on every machine.
process.env.TZ = "UTC";

// jsdom lays nothing out, so it has nothing to scroll and leaves the method out. Some tests run without a document.
if (typeof Element !== "undefined") {
  Element.prototype.scrollIntoView ??= () => undefined;
}
