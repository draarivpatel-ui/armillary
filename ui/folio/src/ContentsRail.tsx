import { Fragment, useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import type { TocEntry } from "./blockify";

export interface ContentsRailProps {
  entries: TocEntry[];
  currentBlock: number;
  onJump: (entry: TocEntry) => void;
}

/** About how tall one contents entry is, for the spacers that keep the scroll bar honest. */
const ESTIMATED_ENTRY_HEIGHT = 28;

/** Extra entries rendered above and below the visible window, so small scrolls do not re-render. */
const OVERSCAN = 20;

/** Sessions with at most this many entries render all of them, exactly as before windowing existed. */
const FULL_RENDER_THRESHOLD = 500;

interface Range {
  start: number;
  end: number;
}

/** Table of contents. Arrow keys walk it, Home and End jump to the ends, Enter or Space opens the section.
 * Long sessions render only the entries near the visible part of the rail, plus the current and focused
 * entries so the current mark and keyboard focus are never lost, with spacers that keep the scroll bar
 * the right length. Short sessions render every entry, as they always did. Entries, order, labels, jump
 * targets and keyboard navigation are unchanged; only how many sit in the DOM at one time changes.
 *
 * The shared useVirtualList hook is not used here: it assumes the scroll container holds only the
 * virtualised items with offsets from zero, but the rail keeps its label above and its hint below the
 * list inside the same scroll container, and moving them out would change how the rail scrolls. */
export function ContentsRail({ entries, currentBlock, onJump }: ContentsRailProps) {
  const listId = useId();
  const navRef = useRef<HTMLElement | null>(null);
  const headerHeightRef = useRef(0);
  const pendingFocusRef = useRef<number | null>(null);
  const focusedIndexRef = useRef<number | null>(null);

  const count = entries.length;
  const virtualized = count > FULL_RENDER_THRESHOLD;

  // the first entry of the current section, or the last one behind it when the reader scrolled past
  const exact = entries.findIndex((entry) => entry.blockIndex === currentBlock);
  const currentEntry =
    exact === -1
      ? entries.reduce((best, entry, index) => (entry.blockIndex <= currentBlock ? index : best), -1)
      : exact;

  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(600);

  const links = entries.map((entry) => `${listId}-${entry.blockIndex}-${entry.level}-${entry.label}`);

  // Measure the header and viewport so scroll maths can account for the label above the list.
  useEffect(() => {
    const nav = navRef.current;
    if (!nav) return;
    const header = nav.querySelector(".folio-rail__label");
    headerHeightRef.current = header?.clientHeight ?? 0;
    if (nav.clientHeight > 0) setViewportHeight(nav.clientHeight);
  }, [count]);

  // When the session opens at a reading position far down, scroll the rail to show the current entry
  // instead of rendering everything up to it.
  useEffect(() => {
    if (!virtualized || currentEntry < 0) return;
    const nav = navRef.current;
    if (!nav) return;
    const headerH = headerHeightRef.current;
    const itemH = ESTIMATED_ENTRY_HEIGHT;
    const entryTop = headerH + currentEntry * itemH;
    const entryBottom = entryTop + itemH;
    const viewTop = nav.scrollTop;
    const viewBottom = viewTop + nav.clientHeight;
    if (entryTop < viewTop || entryBottom > viewBottom) {
      const target = Math.max(0, entryTop - nav.clientHeight / 2);
      nav.scrollTop = target;
      setScrollTop(target);
    }
  }, [virtualized, currentEntry, count]);

  // Compute the ranges to render: the visible window plus overscan, plus the current entry and the
  // focused entry when they sit outside that window. Overlapping ranges are merged.
  const headerH = headerHeightRef.current;
  const itemH = ESTIMATED_ENTRY_HEIGHT;
  let ranges: Range[] = [];
  if (!virtualized || count === 0) {
    ranges = [{ start: 0, end: count }];
  } else {
    const visibleStart = Math.max(0, Math.floor((scrollTop - headerH) / itemH) - OVERSCAN);
    const visibleEnd = Math.min(count, Math.ceil((scrollTop - headerH + viewportHeight) / itemH) + OVERSCAN);
    ranges.push({ start: visibleStart, end: visibleEnd });
    for (const special of [currentEntry, focusedIndexRef.current]) {
      if (special !== null && special >= 0 && special < count && (special < visibleStart || special >= visibleEnd)) {
        ranges.push({ start: special, end: special + 1 });
      }
    }
    ranges.sort((a, b) => a.start - b.start);
    const merged: Range[] = [];
    for (const range of ranges) {
      const last = merged[merged.length - 1];
      if (last && range.start <= last.end) {
        last.end = Math.max(last.end, range.end);
      } else {
        merged.push({ ...range });
      }
    }
    ranges = merged;
  }

  const renderEnd = ranges.length > 0 ? ranges[ranges.length - 1].end : 0;

  // Focus an entry that was outside the window, now that it is rendered. Runs after every render
  // because the ranges are recomputed each time; it does nothing until the entry exists.
  useEffect(() => {
    const pending = pendingFocusRef.current;
    if (pending === null) return;
    const element = document.getElementById(links[pending]);
    if (element) {
      element.focus();
      pendingFocusRef.current = null;
    }
  });

  // Scroll the rail so that the entry at `index` is visible, then focus it once rendered.
  const focusAt = (index: number) => {
    if (index < 0 || index >= count) return;
    const nav = navRef.current;
    if (virtualized && nav) {
      const hh = headerHeightRef.current;
      const ih = ESTIMATED_ENTRY_HEIGHT;
      const entryTop = hh + index * ih;
      const entryBottom = entryTop + ih;
      const viewTop = nav.scrollTop;
      const viewBottom = viewTop + nav.clientHeight;
      if (entryTop < viewTop || entryBottom > viewBottom) {
        const target = Math.max(0, entryTop - nav.clientHeight / 2 + ih / 2);
        nav.scrollTop = target;
        setScrollTop(target);
      }
    }
    const inRange = ranges.some((r) => index >= r.start && index < r.end);
    if (inRange) {
      const element = document.getElementById(links[index]);
      element?.focus();
    } else {
      pendingFocusRef.current = index;
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const activeIndex = links.findIndex((id) => document.getElementById(id) === document.activeElement);
    if (activeIndex === -1) return;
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

  const onScroll = () => {
    const nav = navRef.current;
    if (!nav) return;
    setScrollTop(nav.scrollTop);
    if (nav.clientHeight > 0 && nav.clientHeight !== viewportHeight) {
      setViewportHeight(nav.clientHeight);
    }
  };

  return (
    <nav
      ref={navRef}
      className="folio-rail"
      aria-label="Session contents"
      onKeyDown={onKeyDown}
      onScroll={onScroll}
    >
      <h2 className="folio-rail__label">Contents</h2>
      {ranges.map((range, rangeIndex) => {
        const prevEnd = rangeIndex === 0 ? 0 : ranges[rangeIndex - 1].end;
        const spacerBefore = (range.start - prevEnd) * itemH;
        return (
          <Fragment key={rangeIndex}>
            {spacerBefore > 0 && <div style={{ height: spacerBefore }} aria-hidden="true" />}
            <ul className="folio-toc__list" role="list">
              {entries.slice(range.start, range.end).map((entry, offset) => {
                const index = range.start + offset;
                return (
                  <li
                    key={`${entry.id}-${index}`}
                    role="listitem"
                    className="folio-toc__item"
                    aria-setsize={virtualized ? count : undefined}
                    aria-posinset={virtualized ? index + 1 : undefined}
                  >
                    <a
                      id={links[index]}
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
              })}
            </ul>
          </Fragment>
        );
      })}
      {virtualized && renderEnd < count && (
        <div style={{ height: (count - renderEnd) * itemH }} aria-hidden="true" />
      )}
      <p className="folio-rail__hint">Use the up and down arrows to move through the contents, Enter to open.</p>
    </nav>
  );
}
