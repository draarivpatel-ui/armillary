import { describe, expect, it, vi } from "vitest";
import { makeLongSession } from "../src/data/makeLongSession";
import { mockSessions } from "../src/data/mockSessions";
import { render, renderFolio, scrollTo, setViewport } from "./helpers";
import { Folio } from "../src/Folio";

describe("virtualised page", () => {
  const long = makeLongSession(2000);

  it("turns virtualisation on automatically for long sessions", () => {
    const { page, scrollArea } = renderFolio(long);
    expect(page().getAttribute("data-virtualized")).toBe("true");
    expect(Number(scrollArea().getAttribute("data-total-blocks"))).toBe(2000);
  });

  it("renders only a window of the blocks", () => {
    const { rows, page } = renderFolio(long);
    const rendered = rows();
    expect(rendered.length).toBeGreaterThan(3);
    expect(rendered.length).toBeLessThanOrEqual(40);
    expect(Number(page().getAttribute("data-rendered-blocks"))).toBe(rendered.length);
    // later messages are not on the page yet
    expect(page().textContent).not.toContain("Step 1999:");
  });

  it("stays under half a second to mount", () => {
    const start = performance.now();
    renderFolio(long);
    const elapsed = performance.now() - start;
    expect(elapsed).toBeLessThan(500);
  });

  it("swaps the window when the reader scrolls", async () => {
    const { rows, scrollArea } = renderFolio(long);
    const before = rows().map((row) => row.dataset.messageIndex);
    await scrollTo(scrollArea(), 120_000);
    const after = rows().map((row) => row.dataset.messageIndex);
    expect(after).not.toEqual(before);
    expect(Number(after[0])).toBeGreaterThan(0);
    expect(after.length).toBeLessThanOrEqual(40);
    // the first block of the session has left the DOM
    expect(after).not.toContain(before[0]);
  });

  it("settles a distant hit among tall rows and keeps the reading position as pages append", async () => {
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(739);
    const session = makeLongSession(300);
    const page = (count: number) => (
      <Folio {...session} messages={session.messages.slice(0, count)} totalMessages={300} toolCalls={[]}
        anchorSeq={session.messages[89].seq} anchorPart={{ kind: "body", index: 0 }} />
    );
    try {
      const view = render(page(100));
      const area = view.container.querySelector<HTMLElement>("[data-folio-scroll]")!;
      const target = () => view.container.querySelector<HTMLElement>("#row-89");
      expect(target()?.style.transform).toBe(`translateY(${area.scrollTop + 8}px)`);
      const position = area.scrollTop - 1200;
      await scrollTo(area, position);
      const before = target()?.style.transform;
      expect(before).toBeTruthy();
      view.rerender(page(300));
      expect(area.scrollTop).toBe(position);
      expect(target()?.style.transform).toBe(before);
    } finally {
      height.mockRestore();
    }
  });

  it("abandons an unmounted search target when the reader scrolls away", async () => {
    // No viewport yet. The first row only mounts when the reader returns to the top.
    const session = makeLongSession(200);
    session.messages[0].text = "Heading\n\nSelected paragraph";
    const original = HTMLElement.prototype.scrollIntoView;
    const jump = vi.fn();
    HTMLElement.prototype.scrollIntoView = jump;
    try {
      const { container } = render(
        <Folio {...session} anchorSeq={1} anchorPart={{ kind: "body", index: 0 }}
          defaultViewportHeight={0} overscan={0} />,
      );
      const area = container.querySelector<HTMLElement>("[data-folio-scroll]")!;
      expect(container.querySelector("#row-0")).toBeNull();
      setViewport(area, 800);
      await scrollTo(area, 12_000);
      expect(container.querySelector("#row-100")).not.toBeNull();
      await scrollTo(area, 0);
      expect(container.querySelector("#row-0")).not.toBeNull();
      expect(jump).not.toHaveBeenCalled();
    } finally {
      if (original) HTMLElement.prototype.scrollIntoView = original;
      else Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
  });

  it("shows the whole document when the session is short", () => {
    const { rows, page } = renderFolio(mockSessions.refactor);
    expect(page().getAttribute("data-virtualized")).toBe("false");
    expect(rows()).toHaveLength(mockSessions.refactor.messages.length);
  });

  it("lets the reader force a plain page", () => {
    const { page, rows } = renderFolio(makeLongSession(30), { virtualize: false });
    expect(page().getAttribute("data-virtualized")).toBe("false");
    expect(rows()).toHaveLength(30);
  });

  it("keeps marginalia inside their row while virtualised", async () => {
    const { rows, scrollArea } = renderFolio(long);
    await scrollTo(scrollArea(), 40_000);
    for (const row of rows()) {
      for (const note of row.querySelectorAll("[data-marginalia]")) {
        expect(Number(note.getAttribute("data-anchor-seq"))).toBe(Number(row.dataset.seq));
      }
    }
  });
});
