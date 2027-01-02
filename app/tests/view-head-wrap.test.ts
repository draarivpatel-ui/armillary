import { describe, it, expect } from "vitest";
import fs from "node:fs";
import path from "node:path";

describe("The view head at 200 percent text size", () => {
  const css = fs.readFileSync(path.resolve(__dirname, "../src/App.css"), "utf-8");
  const head = css.match(/\.view-head \{[^}]*\}/s)?.[0] ?? "";

  it("lets the figures go below the title instead of squeezing it", () => {
    // the head wraps, so the figures row goes under the text when both no longer fit side by side
    expect(head).toMatch(/flex-wrap:\s*wrap/);
    // the title column asks for room of its own, so the wrap happens before the title is squeezed
    expect(css).toMatch(/\.view-head > :first-child \{[^}]*flex:\s*1 1/s);
    expect(css).toMatch(/\.view-head > :first-child \{[^}]*align-self:\s*flex-start/s);
  });

  it("keeps the figures beside the title where there is room, aligned as before", () => {
    expect(head).toMatch(/display:\s*flex/);
    expect(head).toMatch(/align-items:\s*flex-end/);
  });

  it("never moves anything at 100 percent text in a window of 960 pixels or wider", () => {
    // measured in a browser with the real styles and real figures: the Almanac's three figures at
    // their widest real counting ("1,284 sessions / 89 days / 23 projects") take 349 pixels, and the
    // window gives the head 960 - 232 (the rail) - 80 (the view's padding) - 24 (the gap) = 624 for
    // the title column. 16rem = 256 pixels leaves 19 more, so nothing wraps even then; the 24rem that
    // came before wanted 384 and sent the figures a row below even at 1000 pixels.
    const basis = css.match(/\.view-head > :first-child \{[^}]*flex:\s*1 1 ([\d.]+)rem/);
    expect(basis, "the title column's room is measured in rem").not.toBeNull();
    const roomPx = parseFloat(basis![1]) * 16;
    const widestRealFiguresPx = 349;
    const headRoomAt960Px = 960 - 232 - 80 - 24;
    expect(roomPx + widestRealFiguresPx).toBeLessThanOrEqual(headRoomAt960Px);
  });

  it("keeps the Field Guide buttons at the edge when their side drops below the title", () => {
    const fieldGuide = fs.readFileSync(path.resolve(__dirname, "../src/views/FieldGuide/FieldGuide.css"), "utf-8");
    expect(fieldGuide).toMatch(/\.fg-head-side \{[^}]*margin-left:\s*auto/s);
  });
});
