import { describe, it, expect } from "vitest";
import fs from "node:fs";
import path from "node:path";

describe("The view head at 200 percent text size", () => {
  const css = fs.readFileSync(path.resolve(__dirname, "../src/App.css"), "utf-8");
  const head = css.match(/\.view-head \{[^}]*\}/s)?.[0] ?? "";

  it("lets the figures go below the title instead of squeezing the lede to a word a line", () => {
    // the head wraps, so the figures row goes under the text when both no longer fit side by side
    expect(head).toMatch(/flex-wrap:\s*wrap/);
    // the title column asks for room of its own, so the wrap happens before the lede is squeezed away
    expect(css).toMatch(/\.view-head > :first-child \{[^}]*flex:\s*1 1/s);
  });

  it("keeps the figures beside the title where there is room, aligned as before", () => {
    expect(head).toMatch(/display:\s*flex/);
    expect(head).toMatch(/align-items:\s*flex-end/);
  });
});
