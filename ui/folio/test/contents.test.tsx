import { describe, expect, it } from "vitest";
import { waitFor } from "@testing-library/react";
import { makeLongSession } from "../src/data/makeLongSession";
import { mockSessions } from "../src/data/mockSessions";
import { Folio } from "../src/index";
import { render, renderFolio, screen, tocLinks, tocNav, user } from "./helpers";

// makeLongSession(n) puts one contents entry on every third message, so n messages make ceil(n/3) entries.
const ENTRIES_2000 = 667;

/** Wait until the rail has built every entry; waitFor polls inside act, so the step timers flush. */
async function waitForAllBuilt(total: number) {
  await waitFor(() => expect(tocLinks()).toHaveLength(total), { timeout: 4000 });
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

  it("reaches a block far down a virtualised session", async () => {
    const { rows, scrollArea } = renderFolio(makeLongSession(2000));
    await waitForAllBuilt(ENTRIES_2000);
    const links = [...tocNav().querySelectorAll("a")];
    const last = links[links.length - 1];
    last.focus();
    await user.keyboard("{Enter}");
    expect(last).toHaveAttribute("aria-current", "true");
    expect(scrollArea().scrollTop).toBeGreaterThan(0);
    expect(rows().some((row) => row.getAttribute("data-current") === "true")).toBe(true);
  });

  it("is a labelled navigation landmark", () => {
    renderFolio(mockSessions.refactor);
    expect(tocNav()).toHaveAccessibleName("Session contents");
  });
});

describe("contents rail steps for long chats", () => {
  it("builds a chat of up to 500 entries all at once", () => {
    renderFolio(makeLongSession(1500));
    expect(tocLinks()).toHaveLength(500);
  });

  it("builds a long rail in steps after the first render", async () => {
    renderFolio(makeLongSession(2000));
    // the first render holds only the first step, not all 667 entries
    const first = tocLinks();
    expect(first.length).toBeGreaterThan(0);
    expect(first.length).toBeLessThan(ENTRIES_2000);
    await waitForAllBuilt(ENTRIES_2000);
    const links = tocLinks();
    expect(links[0].textContent).toContain("Step 1");
    // every entry is an ordinary link, in order, with its words intact
    const indexes = links.map((link) => Number(link.dataset.index));
    expect(indexes).toEqual([...indexes].sort((a, b) => a - b));
    expect(indexes[0]).toBe(0);
    expect(indexes[indexes.length - 1]).toBe(ENTRIES_2000 - 1);
    expect(links[links.length - 1].textContent).toContain("Step 1999");
  });

  it("builds up to the last entry on End and then moves the focus", async () => {
    renderFolio(makeLongSession(2000));
    const links = tocLinks();
    expect(links.length).toBeLessThan(ENTRIES_2000);
    links[0].focus();
    await user.keyboard("{End}");
    // the steps build up to the last entry first; the focus follows when it exists
    await waitForAllBuilt(ENTRIES_2000);
    const all = tocLinks();
    expect(document.activeElement).toBe(all[all.length - 1]);
    // keyboard use continues from there
    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(all[0]);
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(all[1]);
  });

  it("does not pull the focus back when it went elsewhere after End", async () => {
    renderFolio(makeLongSession(2000));
    const links = tocLinks();
    links[0].focus();
    await user.keyboard("{End}");
    expect(tocLinks().length).toBeLessThan(ENTRIES_2000);
    links[5].focus();
    await waitForAllBuilt(ENTRIES_2000);
    expect(document.activeElement).toBe(links[5]);
  });

  it("builds at once what arrives in a chat that opened empty", () => {
    const full = makeLongSession(900, "sess-late-01");
    const view = render(<Folio session={full.session} messages={[]} toolCalls={[]} height={900} />);
    view.rerender(<Folio session={full.session} messages={full.messages} toolCalls={full.toolCalls} height={900} />);
    expect(tocLinks()).toHaveLength(300);
  });

  it("jumps to a built entry with Enter while the rest is still building", async () => {
    const { rows } = renderFolio(makeLongSession(2000));
    const links = tocLinks();
    expect(links.length).toBeLessThan(ENTRIES_2000);
    links[1].focus();
    await user.keyboard("{Enter}");
    expect(links[1]).toHaveAttribute("aria-current", "true");
    expect(rows().some((row) => row.getAttribute("data-current") === "true")).toBe(true);
    await waitForAllBuilt(ENTRIES_2000);
    expect(tocLinks()[1]).toHaveAttribute("aria-current", "true");
  });

  it("keeps focus when a growing chat passes 500 entries", async () => {
    const small = makeLongSession(1500, "sess-grow-01");
    const view = render(
      <Folio session={small.session} messages={small.messages} toolCalls={small.toolCalls} height={900} />,
    );
    expect(tocLinks()).toHaveLength(500);
    const first = tocLinks()[0];
    first.focus();
    // the next page arrives: the same chat, one more entry
    const grown = makeLongSession(1501, "sess-grow-01");
    view.rerender(
      <Folio session={grown.session} messages={grown.messages} toolCalls={grown.toolCalls} height={900} />,
    );
    // the rail goes on from where it is: the new entry follows in a step, nothing is rebuilt or removed
    expect(tocLinks()).toHaveLength(500);
    expect(document.activeElement).toBe(first);
    await waitForAllBuilt(501);
    expect(document.activeElement).toBe(first);
    expect(tocLinks()[500].textContent).toContain("Step 1501");
  });

  it("stops the old chat's steps and starts the new chat fresh", async () => {
    const a = makeLongSession(2000, "sess-a-01");
    const b = makeLongSession(2000, "sess-b-01");
    const view = render(
      <Folio session={a.session} messages={a.messages} toolCalls={a.toolCalls} height={900} />,
    );
    await waitForAllBuilt(ENTRIES_2000);
    view.rerender(
      <Folio session={b.session} messages={b.messages} toolCalls={b.toolCalls} height={900} />,
    );
    // the new chat starts from its own first step, not from where the old one stopped
    const links = tocLinks();
    expect(links.length).toBeGreaterThan(0);
    expect(links.length).toBeLessThan(ENTRIES_2000);
    await waitForAllBuilt(ENTRIES_2000);
    expect(tocLinks()[ENTRIES_2000 - 1].textContent).toContain("Step 1999");
  });
});
