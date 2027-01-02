import { describe, expect, it } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { FOLIO_CSS } from "../src/styles/stylesheet";
import { mockSessions } from "../src/data/mockSessions";
import { act, renderFolio } from "./helpers";

describe("Folio presentation (DS)", () => {
  it("unrolls from the top: a sheet keyed to the session with a decorative roll", () => {
    const { container } = renderFolio(mockSessions.refactor);
    const sheet = container.querySelector("[data-folio-sheet]");
    expect(sheet).not.toBeNull();
    const roll = sheet!.querySelector(".folio-roll");
    expect(roll).toHaveAttribute("aria-hidden", "true");
    expect(sheet!.querySelector("[data-folio-scroll]")).not.toBeNull();
    expect(FOLIO_CSS).toMatch(/@keyframes folio-unroll/);
    expect(FOLIO_CSS).toMatch(/prefers-reduced-motion[\s\S]*\.folio-roll \{ animation: none; display: none; \}/);
  });

  it("gives every diff toggle a stable tour target and an accessible name with its counts", () => {
    renderFolio(mockSessions.refactor);
    const toggles = document.querySelectorAll("[data-folio-diff-toggle]");
    expect(toggles.length).toBeGreaterThan(0);
    const first = toggles[0] as HTMLButtonElement;
    // the accessible name is the visible text plus a hidden verb, so it always contains what is shown (axe)
    expect(first.hasAttribute("aria-label")).toBe(false);
    const visible = Array.from(first.querySelectorAll(".folio-diff__file, .folio-diff__counts"))
      .map((n) => n.textContent ?? "")
      .join(" ")
      .replace(/\s+/g, " ")
      .trim();
    expect(first.textContent?.replace(/\s+/g, " ").trim()).toBe(`Show diff for ${visible}`);
  });

  it("wraps an unbroken title instead of letting it push the find controls away", () => {
    expect(FOLIO_CSS).toMatch(/\.folio-head > div:first-child \{[^}]*min-width: 0/);
    expect(FOLIO_CSS).toMatch(/\.folio-head__title \{[^}]*overflow-wrap: anywhere/);
  });

  it("only adds a clipped title to the tab order", () => {
    const { container } = renderFolio(mockSessions.refactor);
    const title = container.querySelector<HTMLElement>(".folio-head__title")!;
    title.style.lineHeight = "35px";
    const resize = (height: number) => {
      Object.defineProperty(title, "clientHeight", { configurable: true, value: height });
      act(() => { window.dispatchEvent(new Event("resize")); });
    };
    Object.defineProperty(title, "scrollHeight", { value: 140 });
    resize(105);
    expect(title.tabIndex).toBe(0);
    title.focus();
    resize(140);
    expect(title).toHaveFocus();
    act(() => { title.blur(); });
    resize(138); // Slight font overhang, not a fourth line.
    expect(title).not.toHaveAttribute("tabindex");
  });

  it("keeps an open title open until the pointer that left it is up", async () => {
    const { container } = renderFolio(mockSessions.refactor);
    const title = container.querySelector<HTMLElement>(".folio-head__title")!;
    title.style.lineHeight = "35px";
    Object.defineProperty(title, "clientHeight", { value: 105 });
    Object.defineProperty(title, "scrollHeight", { value: 140 });
    act(() => { window.dispatchEvent(new Event("resize")); });
    act(() => { title.focus(); });
    expect(title).toHaveClass("is-open");

    title.scrollTop = 40;
    fireEvent.pointerDown(document.body);
    act(() => { title.blur(); });
    // Folding now would move the button away from under the pointer.
    expect(title).toHaveClass("is-open");
    fireEvent.pointerUp(document.body);
    // The click comes after the release, so the title may fold only after that.
    expect(title).toHaveClass("is-open");
    await waitFor(() => expect(title).not.toHaveClass("is-open"));
    expect(title.scrollTop).toBe(0);

    act(() => { title.focus(); });
    expect(title).toHaveClass("is-open");
    act(() => { title.blur(); });
    expect(title).not.toHaveClass("is-open");
    expect(title.tabIndex).toBe(0);
  });

  it("folds an open title when the reader right-clicks outside it", () => {
    const { container } = renderFolio(mockSessions.refactor);
    const title = container.querySelector<HTMLElement>(".folio-head__title")!;
    title.style.lineHeight = "35px";
    Object.defineProperty(title, "clientHeight", { value: 105 });
    Object.defineProperty(title, "scrollHeight", { value: 140 });
    act(() => { window.dispatchEvent(new Event("resize")); });
    act(() => { title.focus(); });
    expect(title).toHaveClass("is-open");
    title.scrollTop = 40;

    fireEvent.contextMenu(document.body);

    expect(title).not.toHaveClass("is-open");
    expect(title.scrollTop).toBe(0);
  });

  it("keeps an open title open when the reader right-clicks inside it", () => {
    const { container } = renderFolio(mockSessions.refactor);
    const title = container.querySelector<HTMLElement>(".folio-head__title")!;
    title.style.lineHeight = "35px";
    Object.defineProperty(title, "clientHeight", { value: 105 });
    Object.defineProperty(title, "scrollHeight", { value: 140 });
    act(() => { window.dispatchEvent(new Event("resize")); });
    act(() => { title.focus(); });
    expect(title).toHaveClass("is-open");
    title.scrollTop = 40;

    fireEvent.contextMenu(title);

    expect(title).toHaveClass("is-open");
    expect(title.scrollTop).toBe(40);
  });

  it("lets a long export error wrap inside the window", () => {
    const rule = FOLIO_CSS.match(/\n\.folio-status \{([^}]*)\}/)?.[1] ?? "";
    expect(rule).toMatch(/overflow-wrap: anywhere/);
    expect(rule).not.toMatch(/nowrap|flex: none/);
  });

  it("keeps the export status with the export controls", () => {
    const { container } = renderFolio(mockSessions.refactor);
    const groups = container.querySelector(".folio-tools__groups");
    const status = container.querySelector(".folio-tools .folio-status");
    expect(status).not.toBeNull();
    expect(groups?.contains(status!)).toBe(true);
  });

  it("shows the whole title in the exported file and its print, however long it is", () => {
    // the clamp is for the window; the paper and its print carry every letter, as in 0.1.14
    const exportRule = FOLIO_CSS.match(/\.folio-export-doc \.folio-head__title \{([^}]*)\}/);
    expect(exportRule, "the export rules the title by itself").not.toBeNull();
    expect(exportRule![1]).toContain("display: block");
    expect(exportRule![1]).toContain("-webkit-line-clamp: unset");
    expect(exportRule![1]).toContain("overflow: visible");
  });

  it("keeps at least half of an ordinary window for reading, however long the title is", () => {
    // real measurements at the ordinary window of the complaint, 1130 by 750 in the app:
    // the title column there is the window without the app rail (230), the contents rail
    // (220) and the head padding (80), so 600 px. A first prompt of 200 characters in the
    // display serif, at a worst width of 0.55 em a letter, takes six lines of it.
    const block = (name: string) => {
      const found = FOLIO_CSS.match(new RegExp(`\\${name} \\{([^}]*)\\}`));
      expect(found, `rule ${name}`).not.toBeNull();
      return found![1];
    };
    const px = (rules: string, property: string) => {
      const found = rules.match(new RegExp(`${property}: (\\d+(?:\\.\\d+)?)px`));
      return found ? parseFloat(found[1]) : 0;
    };
    const title = block(".folio-head__title");
    const titleSize = px(title, "font-size");
    const titleHeight = parseFloat((title.match(/line-height: ([\d.]+)/) ?? [])[1] ?? "1") * titleSize;
    const clamp = parseInt((title.match(/-webkit-line-clamp: (\d+)/) ?? [])[1] ?? "0", 10);
    const column = 1130 - 230 - 220 - 80;
    const lettersPerLine = Math.floor(column / (titleSize * 0.55));
    const titleLines = Math.ceil(200 / lettersPerLine);
    const shownLines = clamp > 0 ? Math.min(titleLines, clamp) : titleLines;

    const headPad = (FOLIO_CSS.match(/\.folio-head \{[^}]*padding: (\d+)px 40px (\d+)px/) ?? []).slice(1).map(Number);
    const head = headPad[0] + headPad[1] + (12 * 1.5 + 8) + shownLines * titleHeight + (14 * 1.5 + 6);
    const tools = 30 + 14;
    const foot = 10 + 10 + 12 * 1.5 + 1;
    const reading = 750 - head - tools - foot;
    expect(titleLines).toBeGreaterThan(3);
    expect(reading).toBeGreaterThanOrEqual(750 / 2);
  });

  it("breaks unbroken words in the reading text and the contents instead of running past the paper", () => {
    // one long token is wider than the reading column and the rail; anywhere breaks it inside both
    expect(FOLIO_CSS).toMatch(/\.folio-body \{[^}]*overflow-wrap: anywhere/);
    expect(FOLIO_CSS).toMatch(/\.folio-toc__link \{[^}]*overflow-wrap: anywhere/);
    // code and diffs keep their sideways scroll: their pre forbids wrapping, so the wrap never reaches them
    expect(FOLIO_CSS).toMatch(/\.folio-diff__body \{[^}]*white-space: pre/);
  });

  it("puts the find field below the title when there is too little room beside it", () => {
    const rule = FOLIO_CSS.match(/@media \(max-width: (\d+)px\) \{\s*\.folio-head \{ flex-direction: column;/);
    // the app opens 1280 wide, and there the field stays beside the title
    expect(Number(rule?.[1])).toBeGreaterThanOrEqual(1024);
    expect(Number(rule?.[1])).toBeLessThan(1280);
  });

  it("marks errors in the margin rather than colouring the whole note", () => {
    expect(FOLIO_CSS).toMatch(/\.folio-note--error::before \{[\s\S]*?background: var\(--vermilion-page\)/);
    expect(FOLIO_CSS).not.toMatch(/\.folio-note--error \{[^}]*[\s;{]color: var\(--vermilion-page\)/);
  });

  it("shows the Export and Redact controls without a build flag", () => {
    renderFolio(mockSessions.refactor);
    expect(screen.getByRole("group", { name: "Export" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Export Markdown/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Export HTML/i })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: /redact/i })).toBeInTheDocument();
    expect(screen.queryByText(/written as/i)).toBeNull();
  });

  it("styles the toolbar controls (export, redact, find) without native chrome", () => {
    renderFolio(mockSessions.refactor);
    expect(screen.getByRole("group", { name: "Export" })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: /redact/i })).toHaveClass("folio-check__box");
    expect(FOLIO_CSS).toMatch(/\.folio-check__box \{[\s\S]*?appearance: none;/);
    for (const name of [/previous match/i, /next match/i, /clear find/i]) {
      expect(screen.getByRole("button", { name }).querySelector("svg")).not.toBeNull();
    }
  });
});
