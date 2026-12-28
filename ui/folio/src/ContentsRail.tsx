import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import type { TocEntry } from "./blockify";

export interface ContentsRailProps {
  entries: TocEntry[];
  currentBlock: number;
  onJump: (entry: TocEntry) => void;
}

/** About how tall one contents entry is, for the spacer that keeps the scroll bar honest before the entries below are rendered. */
const ESTIMATED_ENTRY_HEIGHT = 28;

/** Entries rendered at first and added in one batch when the reader nears the bottom. */
const RENDER_BATCH = 200;

/** Table of contents. Arrow keys walk it, Home and End jump to the ends, Enter or Space opens the section.
 * Long sessions render the first entries at once and the rest as the reader scrolls, so opening a long
 * chat does not build tens of thousands of links before the first message is on screen. */
export function ContentsRail({ entries, currentBlock, onJump }: ContentsRailProps) {
  const listId = useId();
  const links = entries.map((entry) => `${listId}-${entry.blockIndex}-${entry.level}-${entry.label}`);

  // the first entry of the current section, or the last one behind it when the reader scrolled past
  const exact = entries.findIndex((entry) => entry.blockIndex === currentBlock);
  const currentEntry =
    exact === -1
      ? entries.reduce((best, entry, index) => (entry.blockIndex <= currentBlock ? index : best), -1)
      : exact;

  // Render the first batch, the current entry and a batch around it, and more as the reader scrolls.
  const [renderCount, setRenderCount] = useState(() =>
    Math.min(entries.length, Math.max(RENDER_BATCH, currentEntry + RENDER_BATCH)),
  );
  const pendingFocus = useRef<number | null>(null);
  const navRef = useRef<HTMLElement | null>(null);

  // Keep the current entry rendered when the reading position moves.
  useEffect(() => {
    if (currentEntry >= renderCount) {
      setRenderCount(Math.min(entries.length, currentEntry + RENDER_BATCH));
    }
  }, [currentEntry, renderCount, entries.length]);

  // Focus an entry that was not rendered yet, now that it is.
  useEffect(() => {
    if (pendingFocus.current !== null && pendingFocus.current < renderCount) {
      const element = document.getElementById(links[pendingFocus.current]);
      element?.focus();
      pendingFocus.current = null;
    }
  }, [renderCount, links]);

  const focusAt = (index: number) => {
    if (index >= renderCount) {
      pendingFocus.current = index;
      setRenderCount(Math.min(entries.length, index + RENDER_BATCH));
      return;
    }
    const element = document.getElementById(links[index]);
    element?.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const activeIndex = links.findIndex((id) => document.getElementById(id) === document.activeElement);
    if (activeIndex === -1) return;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusAt(Math.min(entries.length - 1, activeIndex + 1));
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
        focusAt(entries.length - 1);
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
    if (!nav || renderCount >= entries.length) return;
    const { scrollTop, clientHeight, scrollHeight } = nav;
    if (scrollTop + clientHeight > scrollHeight - 400) {
      setRenderCount(Math.min(entries.length, renderCount + RENDER_BATCH));
    }
  };

  const rendered = entries.slice(0, renderCount);
  const remaining = entries.length - renderCount;

  return (
    <nav
      ref={navRef}
      className="folio-rail"
      aria-label="Session contents"
      onKeyDown={onKeyDown}
      onScroll={onScroll}
    >
      <h2 className="folio-rail__label">Contents</h2>
      <ul className="folio-toc__list" role="list">
        {rendered.map((entry, index) => (
          <li key={`${entry.id}-${index}`} role="listitem" className="folio-toc__item">
            <a
              id={links[index]}
              className={entry.level === 1 ? "folio-toc__link" : "folio-toc__link folio-toc__link--minor"}
              href={`#${entry.id}`}
              aria-current={index === currentEntry ? "true" : undefined}
              onClick={(event) => {
                event.preventDefault();
                onJump(entry);
              }}
            >
              {entry.label}
            </a>
          </li>
        ))}
      </ul>
      {remaining > 0 && (
        <div style={{ height: remaining * ESTIMATED_ENTRY_HEIGHT }} aria-hidden="true" />
      )}
      <p className="folio-rail__hint">Use the up and down arrows to move through the contents, Enter to open.</p>
    </nav>
  );
}
