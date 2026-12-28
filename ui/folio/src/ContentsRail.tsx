import { useEffect, useId, useLayoutEffect, useRef, type KeyboardEvent } from "react";
import type { TocEntry } from "./blockify";
import { useVirtualList } from "./virtual/useVirtualList";

export interface ContentsRailProps {
  entries: TocEntry[];
  currentBlock: number;
  onJump: (entry: TocEntry) => void;
}

/** Estimate for entries not yet measured; a measured height replaces it as soon as the row renders. */
const ESTIMATED_ENTRY_HEIGHT = 28;

/** Extra entries rendered above and below the visible window, so small scrolls do not re-render. */
const OVERSCAN = 20;

/** Sessions with at most this many entries render all of them, exactly as before windowing existed. */
const FULL_RENDER_THRESHOLD = 500;

/** Viewport height assumed before the real one is known (server render, jsdom). */
const FALLBACK_VIEWPORT = 600;

interface Range {
  start: number;
  end: number;
}

/** Table of contents. Arrow keys walk it, Home and End jump to the ends, Enter or Space opens the section.
 * Long sessions render only the entries near the visible part of the rail, plus the current and focused
 * entries so the current mark and keyboard focus are never lost. Rendered entries sit at their measured
 * offsets inside a list as tall as the whole contents, the same way the message rows window themselves,
 * so the scroll bar stays honest and scrolling never changes what an entry's position is. Short sessions
 * render every entry in normal flow, as they always did. Entries, order, labels, jump targets, keyboard
 * navigation and the rail never scrolling by itself are unchanged; only how many sit in the DOM at one
 * time changes.
 *
 * The shared useVirtualList hook measures each rendered row. The 2 px spacing between entries lives on
 * the item as padding-bottom instead of a flex gap, in every rail, so the measured height includes it;
 * item positions and the total height are exactly what the flex gap gave before. Heights measured while
 * a session is still short stay valid when later pages push it past the windowing threshold. The label
 * above the list shifts positions by about 46 px, which the overscan covers; the hint below sits after
 * the sized list. Height memory belongs to one session: Folio keys this component by session id, the
 * same way it keys the message sheet, so another chat never inherits measured heights. */
export function ContentsRail({ entries, currentBlock, onJump }: ContentsRailProps) {
  const listId = useId();
  const pendingFocusRef = useRef<number | null>(null);
  const focusedIndexRef = useRef<number | null>(null);
  const rangesRef = useRef<Range[]>([]);

  const count = entries.length;
  const virtualized = count > FULL_RENDER_THRESHOLD;

  const list = useVirtualList({
    count,
    estimate: ESTIMATED_ENTRY_HEIGHT,
    overscan: OVERSCAN,
    fallbackViewport: FALLBACK_VIEWPORT,
    enabled: virtualized,
  });

  // the first entry of the current section, or the last one behind it when the reader scrolled past
  const exact = entries.findIndex((entry) => entry.blockIndex === currentBlock);
  const currentEntry =
    exact === -1
      ? entries.reduce((best, entry, index) => (entry.blockIndex <= currentBlock ? index : best), -1)
      : exact;

  // Ids are built only for entries that are rendered or looked up, never for the whole list.
  const linkIdAt = (index: number) => {
    const entry = entries[index];
    return `${listId}-${entry.blockIndex}-${entry.level}-${entry.label}`;
  };

  // The visible window plus the current and the focused entry when they sit outside it. Overlapping
  // ranges are merged. In a short session every entry is rendered.
  let ranges: Range[];
  if (!virtualized || count === 0) {
    ranges = count === 0 ? [] : [{ start: 0, end: count }];
  } else {
    const first = list.first;
    const last = list.last;
    const all: Range[] = [{ start: first, end: last }];
    for (const special of [currentEntry, focusedIndexRef.current]) {
      if (special !== null && special >= 0 && special < count && (special < first || special >= last)) {
        all.push({ start: special, end: special + 1 });
      }
    }
    all.sort((a, b) => a.start - b.start);
    const merged: Range[] = [];
    for (const range of all) {
      const previous = merged[merged.length - 1];
      if (previous && range.start <= previous.end) {
        previous.end = Math.max(previous.end, range.end);
      } else {
        merged.push({ ...range });
      }
    }
    ranges = merged;
  }

  // Event handlers run between renders, so they read the ranges of the last committed render.
  useLayoutEffect(() => {
    rangesRef.current = ranges;
  });

  // Focus an entry that was outside the window, now that it is rendered. Runs after every render
  // because the ranges are recomputed each time; it does nothing until the entry exists.
  useEffect(() => {
    const pending = pendingFocusRef.current;
    if (pending === null) return;
    const element = document.getElementById(linkIdAt(pending));
    if (element) {
      element.focus();
      pendingFocusRef.current = null;
    }
  });

  // Focus the entry at `index`. When it is rendered the browser scrolls it into view on focus, as
  // it always did; when it is outside the window, scroll the rail to it first and focus once rendered.
  const focusAt = (index: number) => {
    if (index < 0 || index >= count) return;
    const inRange = rangesRef.current.some((range) => index >= range.start && index < range.end);
    if (inRange || !virtualized) {
      document.getElementById(linkIdAt(index))?.focus();
    } else {
      pendingFocusRef.current = index;
      list.scrollToIndex(index);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const activeIndex = focusedIndexRef.current;
    if (activeIndex === null || activeIndex < 0 || activeIndex >= count) return;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusAt(Math.min(count - 1, activeIndex + 1));
        break;
      case "ArrowUp":
        event.preventDefault();
        focusAt(Math.max(0, activeIndex - 1));
        break;
      case "Home":
        event.preventDefault();
        focusAt(0);
        break;
      case "End":
        event.preventDefault();
        focusAt(count - 1);
        break;
      case "Enter":
      case " ":
      case "Spacebar":
        event.preventDefault();
        onJump(entries[activeIndex]);
        break;
    }
  };

  const renderEntry = (entry: TocEntry, index: number, floating: boolean) => (
    <li
      key={`${entry.id}-${index}`}
      ref={list.measure(index)}
      role="listitem"
      className={floating ? "folio-toc__item folio-toc__item--floating" : "folio-toc__item"}
      style={
        floating
          ? { transform: `translateY(${list.offsetOf(index)}px)`, paddingBottom: index === count - 1 ? 0 : undefined }
          : index === count - 1
            ? { paddingBottom: 0 }
            : undefined
      }
      aria-setsize={floating ? count : undefined}
      aria-posinset={floating ? index + 1 : undefined}
    >
      <a
        id={linkIdAt(index)}
        className={entry.level === 1 ? "folio-toc__link" : "folio-toc__link folio-toc__link--minor"}
        href={`#${entry.id}`}
        aria-current={index === currentEntry ? "true" : undefined}
        onFocus={() => {
          focusedIndexRef.current = index;
        }}
        onBlur={() => {
          if (focusedIndexRef.current === index) focusedIndexRef.current = null;
        }}
        onClick={(event) => {
          event.preventDefault();
          onJump(entry);
        }}
      >
        {entry.label}
      </a>
    </li>
  );

  return (
    <nav className="folio-rail" aria-label="Session contents" onKeyDown={onKeyDown} ref={list.scrollRef}>
      <h2 className="folio-rail__label">Contents</h2>
      {virtualized ? (
        <ul className="folio-toc__list folio-toc__list--windowed" role="list" style={{ height: list.totalHeight }}>
          {ranges.map((range) =>
            entries.slice(range.start, range.end).map((entry, offset) => renderEntry(entry, range.start + offset, true)),
          )}
        </ul>
      ) : (
        <ul className="folio-toc__list" role="list">
          {entries.map((entry, index) => renderEntry(entry, index, false))}
        </ul>
      )}
      <p className="folio-rail__hint">Use the up and down arrows to move through the contents, Enter to open.</p>
    </nav>
  );
}
