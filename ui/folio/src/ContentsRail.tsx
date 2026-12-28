import {
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import type { TocEntry } from "./blockify";

export interface ContentsRailProps {
  entries: TocEntry[];
  currentBlock: number;
  onJump: (entry: TocEntry) => void;
}

/** Chats up to this many entries build all at once, as before. */
const ALL_AT_ONCE = 500;
/** The first render of a longer chat builds this many entries; the rest follows in steps of this size. */
const FIRST_STEP = 300;
const STEP = 300;
/** Timer behind each step, for browsers where idle callbacks are missing or never come. */
const STEP_DELAY_MS = 120;

function linkId(listId: string, entry: TocEntry): string {
  return `${listId}-${entry.blockIndex}-${entry.level}-${entry.label}`;
}

interface GroupProps {
  entries: TocEntry[];
  start: number;
  end: number;
  listId: string;
  currentEntry: number;
  onJump: (entry: TocEntry) => void;
}

function sameEntry(a: TocEntry | undefined, b: TocEntry | undefined): boolean {
  return (
    a === b ||
    (a !== undefined &&
      b !== undefined &&
      a.id === b.id &&
      a.label === b.label &&
      a.blockIndex === b.blockIndex &&
      a.level === b.level)
  );
}

/**
 * A group re-renders only when its own rows change. A step mounts one new group and leaves the
 * earlier ones alone; a page that arrives re-renders only groups whose rows actually changed; a
 * moved current mark re-renders only the groups holding the old and the new mark.
 */
function groupUnchanged(prev: GroupProps, next: GroupProps): boolean {
  if (
    prev.start !== next.start ||
    prev.end !== next.end ||
    prev.listId !== next.listId ||
    prev.onJump !== next.onJump
  ) {
    return false;
  }
  if (prev.entries !== next.entries) {
    for (let i = prev.start; i < prev.end; i++) {
      if (!sameEntry(prev.entries[i], next.entries[i])) return false;
    }
  }
  if (prev.currentEntry !== next.currentEntry) {
    const holds = (index: number) => index >= prev.start && index < prev.end;
    return !holds(prev.currentEntry) && !holds(next.currentEntry);
  }
  return true;
}

const TocGroup = memo(function TocGroup({
  entries,
  start,
  end,
  listId,
  currentEntry,
  onJump,
}: GroupProps) {
  const items: ReactNode[] = [];
  for (let index = start; index < end; index++) {
    const entry = entries[index];
    items.push(
      <li key={`${entry.id}-${index}`} role="listitem" className="folio-toc__item">
        <a
          id={linkId(listId, entry)}
          data-index={index}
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
      </li>,
    );
  }
  return <>{items}</>;
}, groupUnchanged);

/**
 * Table of contents. Arrow keys walk it, Home and End jump to the ends, Enter or Space opens the
 * section. Every entry stays an ordinary link in normal flow and in order; a long chat builds the
 * first entries on the first render and the rest in steps, and nothing is ever taken out again.
 */
export function ContentsRail({ entries, currentBlock, onJump }: ContentsRailProps) {
  const listId = useId();
  const count = entries.length;

  // the first entry of the current section, or the last one behind it when the reader scrolled past
  const currentEntry = useMemo(() => {
    const exact = entries.findIndex((entry) => entry.blockIndex === currentBlock);
    return exact === -1
      ? entries.reduce((best, entry, index) => (entry.blockIndex <= currentBlock ? index : best), -1)
      : exact;
  }, [entries, currentBlock]);

  // How many leading entries are in the page. Short chats build all at once; a longer chat builds
  // the first step now, or up to the current entry when that is further down, and the rest in steps.
  const [built, setBuilt] = useState(() =>
    count <= ALL_AT_ONCE ? count : Math.min(count, Math.max(FIRST_STEP, currentEntry + 1)),
  );

  // Messages can arrive after the rail is in the page: build the first part of them at once too.
  const least = count <= ALL_AT_ONCE ? count : FIRST_STEP;
  if (built < least) setBuilt(least);

  // The jump handler Folio passes is new on every render of its own; groups must not see that.
  const onJumpRef = useRef(onJump);
  useLayoutEffect(() => {
    onJumpRef.current = onJump;
  });
  const stableOnJump = useCallback((entry: TocEntry) => onJumpRef.current(entry), []);

  // The rest of the entries follow in steps, once the first messages are on the screen. Each step
  // adds one group; the memoized groups keep a step from building or comparing the earlier ones.
  // An idle callback runs a step when the page is quiet; a short timer is the fallback where idle
  // callbacks are missing or never come, so a step always happens.
  useEffect(() => {
    if (built >= count) return;
    let done = false;
    let idle: number | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const w = window as Window & {
      requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number;
      cancelIdleCallback?: (id: number) => void;
    };
    const fire = () => {
      if (done) return;
      done = true;
      setBuilt((b) => Math.min(count, b + STEP));
    };
    if (typeof w.requestIdleCallback === "function") {
      idle = w.requestIdleCallback(fire, { timeout: 500 });
    }
    timer = setTimeout(fire, STEP_DELAY_MS);
    return () => {
      done = true;
      if (idle !== null && typeof w.cancelIdleCallback === "function") w.cancelIdleCallback(idle);
      if (timer !== null) clearTimeout(timer);
    };
  }, [built, count]);

  // A jump from outside the rail (find, an anchor) can move the current entry past what is built.
  // Build up to it; within a chat built only grows, so no entry is ever taken out again.
  useEffect(() => {
    if (currentEntry >= built && currentEntry < count) {
      setBuilt(currentEntry + 1);
    }
  }, [currentEntry, built, count]);

  // A key that targets an entry not built yet waits for the steps to build up to it, then moves
  // the focus. Another key, or a focus that went somewhere else, ends the wait.
  const pendingFocus = useRef<{ target: number; from: Element | null } | null>(null);
  const focusIndex = (index: number) => {
    if (count === 0) return;
    const target = Math.max(0, Math.min(count - 1, index));
    pendingFocus.current = null;
    if (target < built) {
      document.getElementById(linkId(listId, entries[target]))?.focus();
    } else {
      pendingFocus.current = { target, from: document.activeElement };
    }
  };

  useLayoutEffect(() => {
    const pending = pendingFocus.current;
    if (pending === null) return;
    const { target, from } = pending;
    if (target >= count || document.activeElement !== from) {
      pendingFocus.current = null;
      return;
    }
    if (target < built) {
      pendingFocus.current = null;
      document.getElementById(linkId(listId, entries[target]))?.focus();
    }
  }, [built, count, entries, listId]);

  // One lookup per press: the focused link carries its own index, so no scan of the entries.
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const active = document.activeElement as HTMLElement | null;
    const raw = active?.dataset?.index;
    if (raw === undefined) return;
    const activeIndex = Number(raw);
    if (!Number.isInteger(activeIndex) || activeIndex < 0 || activeIndex >= count) return;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusIndex(activeIndex + 1);
        break;
      case "ArrowUp":
        event.preventDefault();
        focusIndex(activeIndex - 1);
        break;
      case "Home":
        event.preventDefault();
        focusIndex(0);
        break;
      case "End":
        event.preventDefault();
        focusIndex(count - 1);
        break;
      case "Enter":
      case " ":
      case "Spacebar":
        event.preventDefault();
        pendingFocus.current = null;
        onJumpRef.current(entries[activeIndex]);
        break;
    }
  };

  const renderCount = Math.min(built, count);
  const groups: ReactNode[] = [];
  for (let start = 0; start < renderCount; start += STEP) {
    groups.push(
      <TocGroup
        key={start}
        entries={entries}
        start={start}
        end={Math.min(start + STEP, renderCount)}
        listId={listId}
        currentEntry={currentEntry}
        onJump={stableOnJump}
      />,
    );
  }

  return (
    <nav className="folio-rail" aria-label="Session contents" onKeyDown={onKeyDown}>
      <h2 className="folio-rail__label">Contents</h2>
      <ul className="folio-toc__list" role="list">
        {groups}
      </ul>
      <p className="folio-rail__hint">Use the up and down arrows to move through the contents, Enter to open.</p>
    </nav>
  );
}
