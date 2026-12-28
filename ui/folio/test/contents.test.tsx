import { describe, expect, it } from "vitest";
import { makeLongSession } from "../src/data/makeLongSession";
import { mockSessions } from "../src/data/mockSessions";
import { renderFolio, screen, tocNav, user, act } from "./helpers";
import { render } from "@testing-library/react";
import { Folio } from "../src/Folio";

/** Set the scroll geometry of the rail the way a real browser would report it:
 * scrollHeight is the full content height including spacers, not a hand-picked small number.
 * makeLongSession(2000) yields 667 TOC entries (one per user prompt, every third message). */
const TOTAL_ENTRIES = 667;
const ITEM_H = 28;
const HEADER_H = 30;
const HINT_H = 40;

function setRailGeometry(nav: HTMLElement, scrollTop: number, clientHeight: number) {
  const fullHeight = HEADER_H + TOTAL_ENTRIES * ITEM_H + HINT_H;
  Object.defineProperty(nav, "scrollTop", { configurable: true, writable: true, value: scrollTop });
  Object.defineProperty(nav, "clientHeight", { configurable: true, value: clientHeight });
  Object.defineProperty(nav, "scrollHeight", { configurable: true, value: fullHeight });
}

describe("contents rail", () => {
  it("lists a link per user prompt plus the major headings", () => {
    renderFolio(mockSessions.refactor);
    const links = screen.getAllByRole("link").filter((el) => tocNav().contains(el));
    expect(links).toHaveLength(3);
    expect(links.map((l) => l.textContent?.trim()).slice(0, 2)).toEqual([
      "Split src/payments.ts into an adapter for the gateway and a store for local",
      "Plan",
    ]);
  });

  it("jumps to a section on Enter and marks it current", async () => {
    const { rows } = renderFolio(mockSessions.refactor);
    const links = [...tocNav().querySelectorAll("a")];
    links[0].focus();
    await user.keyboard("{Enter}");
    expect(links[0]).toHaveAttribute("aria-current", "true");
    expect(rows()[0].getAttribute("data-current")).toBe("true");

    links[2].focus();
    await user.keyboard("{Enter}");
    expect(links[2]).toHaveAttribute("aria-current", "true");
    expect(rows()[5].dataset.messageIndex).toBe("5");
    expect(rows()[5].getAttribute("data-current")).toBe("true");
  });

  it("moves focus with arrow keys, Home and End", async () => {
    renderFolio(mockSessions.planning);
    const links = [...tocNav().querySelectorAll("a")];
    links[0].focus();
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(links[1]);
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(links[2]);
    await user.keyboard("{End}");
    expect(document.activeElement).toBe(links[links.length - 1]);
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(links[links.length - 1]);
    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(links[0]);
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(links[0]);
  });

  it("activates with Space as well as Enter", async () => {
    renderFolio(mockSessions.planning);
    const links = [...tocNav().querySelectorAll("a")];
    links[1].focus();
    await user.keyboard(" ");
    expect(links[1]).toHaveAttribute("aria-current", "true");
  });

  it("is a labelled navigation landmark", () => {
    renderFolio(mockSessions.refactor);
    expect(tocNav()).toHaveAccessibleName("Session contents");
  });

  it("renders only a window of entries for a long session, not all of them", () => {
    renderFolio(makeLongSession(2000));
    const links = [...tocNav().querySelectorAll("a")];
    expect(links.length).toBeLessThan(300);
    expect(links.length).toBeGreaterThan(0);
  });

  it("shows entries in the middle of a long rail when scrolled there", async () => {
    // Scroll to the middle (~entry 333, label "Step 1000: ...").
    // On the old batched code the spacer made scrollHeight about 18,700 px, so
    // "near the bottom" was false at the middle and no middle entries ever rendered.
    renderFolio(makeLongSession(2000));
    const nav = tocNav();
    const middleScrollTop = Math.floor((TOTAL_ENTRIES / 2) * ITEM_H); // ~9,300 px
    setRailGeometry(nav, middleScrollTop, 600);
    await act(async () => {
      nav.dispatchEvent(new Event("scroll", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const links = [...nav.querySelectorAll("a")];
    expect(links.length).toBeLessThan(300);
    expect(links.length).toBeGreaterThan(0);
    // Entries around the middle must be in the DOM now. Entry 333 is "Step 1000: ...".
    const labels = links.map((l) => l.textContent ?? "");
    expect(labels.some((l) => l.includes("Step 1000"))).toBe(true);
  });

  it("End then Home keeps the rendered entry count low", async () => {
    // On the old code End set renderCount to entries.length, rendering all 667 entries.
    renderFolio(makeLongSession(2000));
    const nav = tocNav();
    setRailGeometry(nav, 0, 600);
    const firstLink = nav.querySelector("a");
    expect(firstLink).not.toBeNull();
    firstLink!.focus();
    await user.keyboard("{End}");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const afterEnd = nav.querySelectorAll("a").length;
    expect(afterEnd).toBeLessThan(300);
    // The last entry must be focused and rendered.
    const labels = [...nav.querySelectorAll("a")].map((l) => l.textContent ?? "");
    expect(labels.some((l) => l.includes("Step 1999"))).toBe(true);
    await user.keyboard("{Home}");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const afterHome = nav.querySelectorAll("a").length;
    expect(afterHome).toBeLessThan(300);
  });

  it("renders entries that arrive after mounting", async () => {
    // The real app loads messages in pages. Start with a few entries, then many arrive.
    // On the old code renderCount was fixed at mount, so late entries never rendered.
    const session = makeLongSession(2000);
    const few = {
      ...session,
      messages: session.messages.slice(0, 10),
      toolCalls: session.toolCalls.slice(0, 2),
    };
    const view = render(
      <Folio
        session={few.session}
        messages={few.messages}
        toolCalls={few.toolCalls}
        height={900}
      />,
    );
    const nav = view.container.querySelector<HTMLElement>(".folio-rail")!;
    const initialLinks = nav.querySelectorAll("a").length;
    expect(initialLinks).toBeLessThanOrEqual(10);

    // Now the rest of the pages arrive.
    view.rerender(
      <Folio
        session={session.session}
        messages={session.messages}
        toolCalls={session.toolCalls}
        height={900}
      />,
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // Scroll to the middle of the now-long rail.
    setRailGeometry(nav, 9300, 600);
    await act(async () => {
      nav.dispatchEvent(new Event("scroll", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const links = [...nav.querySelectorAll("a")];
    expect(links.length).toBeGreaterThan(0);
    expect(links.length).toBeLessThan(300);
    const labels = links.map((l) => l.textContent ?? "");
    expect(labels.some((l) => l.includes("Step 1000"))).toBe(true);
  });

  it("opening at the last message stays at a few hundred nodes", () => {
    // On the old code the initial renderCount was max(200, currentEntry + 200),
    // so opening at the last entry rendered everything up to it.
    const session = makeLongSession(2000);
    const lastMessage = session.messages[session.messages.length - 1];
    const view = render(
      <Folio
        session={session.session}
        messages={session.messages}
        toolCalls={session.toolCalls}
        height={900}
        anchorSeq={lastMessage.seq}
      />,
    );
    const nav = view.container.querySelector<HTMLElement>(".folio-rail")!;
    const links = nav.querySelectorAll("a");
    expect(links.length).toBeLessThan(300);
    expect(links.length).toBeGreaterThan(0);
    // The current entry (near the end) must be rendered and marked.
    const current = nav.querySelector("[aria-current='true']");
    expect(current).not.toBeNull();
  });

  it("keeps focus when the focused entry would leave the window", async () => {
    renderFolio(makeLongSession(2000));
    const nav = tocNav();
    setRailGeometry(nav, 0, 600);
    const firstLink = nav.querySelector("a")!;
    firstLink.focus();
    // Scroll far down so the focused entry would leave the visible window.
    setRailGeometry(nav, 15000, 600);
    await act(async () => {
      nav.dispatchEvent(new Event("scroll", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // The focused entry must still be in the DOM and still focused.
    expect(document.activeElement).toBe(firstLink);
    expect(nav.contains(firstLink)).toBe(true);
  });

  it("sets aria-setsize and aria-posinset on windowed entries", () => {
    renderFolio(makeLongSession(2000));
    const nav = tocNav();
    const items = [...nav.querySelectorAll("[role='listitem']")];
    expect(items.length).toBeGreaterThan(0);
    for (const item of items) {
      expect(item.getAttribute("aria-setsize")).toBe(String(TOTAL_ENTRIES));
      const posinset = Number(item.getAttribute("aria-posinset"));
      expect(posinset).toBeGreaterThan(0);
      expect(posinset).toBeLessThanOrEqual(TOTAL_ENTRIES);
    }
  });

  it("does not move the rail when more entries arrive", async () => {
    // The real app loads messages in pages. On 92f31b3 an effect scrolled the rail to the
    // current entry whenever the count changed, so pages arriving while the reader had
    // scrolled the rail away yanked it back. On main the rail never scrolls by itself.
    const session = makeLongSession(2000);
    const view = renderFolio(session);
    const nav = tocNav();
    setRailGeometry(nav, 9300, 600);
    await act(async () => {
      nav.dispatchEvent(new Event("scroll", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(nav.scrollTop).toBe(9300);

    // More pages arrive: the same session, more messages.
    const larger = makeLongSession(3000);
    view.rerender(
      <Folio
        session={larger.session}
        messages={larger.messages}
        toolCalls={larger.toolCalls}
        height={900}
      />,
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(nav.scrollTop).toBe(9300);
  });

  it("renders short sessions in full, exactly as before", () => {
    renderFolio(mockSessions.refactor);
    const links = [...tocNav().querySelectorAll("a")];
    expect(links).toHaveLength(3);
    // No aria-setsize on short sessions (not windowed).
    const items = [...tocNav().querySelectorAll("[role='listitem']")];
    for (const item of items) {
      expect(item.getAttribute("aria-setsize")).toBeNull();
    }
  });
});
