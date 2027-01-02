import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { buildBlocks, type MarginalNote, type TocEntry } from "./blockify";
import type { AnchorPart } from "./contract";
import { ContentsRail } from "./ContentsRail";
import { Marginalia } from "./components/Marginalia";
import { Row } from "./components/Row";
import { FindBar } from "./components/FindBar";
import { layoutSidenotes, NARROW_QUERY, SidenoteLayoutContext } from "./components/sidenotes";
import { useVirtualList } from "./virtual/useVirtualList";
import { buildFind } from "./find";
import {
  agentLabel,
  exportFileName,
  exportHtmlAsync,
  exportMarkdown,
  formatDuration,
  modelLabel,
  titleLabel,
  tokensLabel,
  turnsWord,
  type ExportFormat,
  type ExportResult,
  type ExportSaveAnswer,
} from "./export";
import { injectFolioCss } from "./styles/stylesheet";
import type { Message, NormalizedSession, Session, Theme, ToolCall } from "./types";

/** A small engraved leaf with a down stroke: export. */
function ExportGlyph() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <path d="M7 3.5h7l4 4V20.5H7z" />
      <path d="M12 10v6.5M9.25 13.75L12 16.5l2.75-2.75" />
    </svg>
  );
}

function PinGlyph() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <path className="folio-pin__body" d="M12 21.25s-6.25-5.35-6.25-10.5a6.25 6.25 0 1 1 12.5 0c0 5.15-6.25 10.5-6.25 10.5Z" />
      <circle cx="12" cy="10.75" r="1.7" fill="currentColor" stroke="none" />
    </svg>
  );
}

/** Layout passes a jump may take. It needs a few; the limit only keeps it from going on for ever. */
const MAX_JUMP_PASSES = 20;

export interface FolioProps {
  session: Session;
  messages: Message[];
  toolCalls: ToolCall[];
  theme?: Theme;
  /** Show the notes column. */
  marginalia?: boolean;
  showContents?: boolean;
  virtualize?: boolean | "auto";
  /** Inline height of the scroll area. */
  height?: number;
  itemEstimateHeight?: number;
  overscan?: number;
  /** Used when the container has no layout yet (server render, jsdom). */
  defaultViewportHeight?: number;
  /** Sessions longer than this many blocks window themselves when virtualize is "auto". */
  autoThreshold?: number;
  /** About how many blocks a paged session will have. The first value decides whether it windows itself. */
  expectedBlocks?: number;
  /** Saves one rendered export and answers whether the native dialog wrote it. */
  onExport?: (result: ExportResult) => ExportSaveAnswer | Promise<ExportSaveAnswer>;
  /** Reads the complete session when the reader itself has only the first pages. */
  exportSource?: () => Promise<NormalizedSession>;
  /** Show the Export controls. */
  exportEnabled?: boolean;
  pinned?: boolean;
  onTogglePin?: () => void | Promise<void>;
  /** App-specific session actions beside the built-in Pin action. */
  actions?: ReactNode;
  /** Message seq to bring into view: the last row whose seq is at or before it (the first row if none). */
  anchorSeq?: number | null;
  anchorPart?: AnchorPart;
}

export function Folio(props: FolioProps) {
  const {
    session,
    messages,
    toolCalls,
    theme = "dark",
    marginalia = true,
    showContents = true,
    virtualize = "auto",
    height,
    itemEstimateHeight = 120,
    overscan = 5,
    defaultViewportHeight = 800,
    autoThreshold = 150,
  } = props;

  const plan = useMemo(() => buildBlocks(messages, toolCalls), [messages, toolCalls]);
  const toolOnly = plan.blocks.length === 0;
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(-1);
  const [noteJump, setNoteJump] = useState(0);
  const [currentBlock, setCurrentBlock] = useState(0);
  const [exportNote, setExportNote] = useState("nothing exported yet");
  const [redactExport, setRedactExport] = useState(true);
  const exportBusy = useRef(false);
  const [exporting, setExporting] = useState(false);
  const exportVisible = useRef({ mounted: true, sessionId: session.id });
  exportVisible.current.sessionId = session.id;
  useEffect(() => {
    exportVisible.current.mounted = true;
    return () => {
      exportVisible.current.mounted = false;
    };
  }, []);
  const [pinning, setPinning] = useState(false);
  const [pinNote, setPinNote] = useState<string | null>(null);
  const find = useMemo(() => buildFind(plan, query, active), [plan, query, active]);

  // Decided once: later pages must not switch the mode under the reader, unless the guess was far too low.
  const [expected] = useState(props.expectedBlocks);
  const rows = plan.blocks.length;
  const long = expected === undefined ? rows > autoThreshold : expected > autoThreshold || rows > autoThreshold * 2;
  const enabled = rows > 0 && (virtualize === true || (virtualize === "auto" && long));
  const list = useVirtualList({
    count: plan.blocks.length,
    estimate: itemEstimateHeight,
    overscan,
    fallbackViewport: defaultViewportHeight,
    enabled,
  });

  const notesByAnchor = useMemo(() => {
    const map = new Map<number, MarginalNote[]>();
    for (const note of plan.marginalia) {
      if (note.anchorIndex === null) continue;
      const bucket = map.get(note.anchorIndex) ?? [];
      bucket.push(note);
      map.set(note.anchorIndex, bucket);
    }
    return map;
  }, [plan.marginalia]);

  const scrollToBlock = useCallback(
    (blockIndex: number) => {
      setCurrentBlock(blockIndex);
      if (enabled) {
        list.scrollToIndex(blockIndex);
        return;
      }
      const node = document.getElementById(`row-${blockIndex}`);
      if (node?.scrollIntoView) node.scrollIntoView({ block: "start" });
    },
    [enabled, list],
  );

  // layout effect, so the stylesheet is in before the first note-stacking pass reads any geometry
  useLayoutEffect(() => {
    injectFolioCss();
  }, []);

  // Notes sit beside their message without adding to its row, so a layout pass stacks them.
  const pageRef = useRef<HTMLElement | null>(null);
  const relayout = useCallback(() => {
    if (pageRef.current) layoutSidenotes(pageRef.current);
  }, []);

  // Remember where a plain page landed until the reader scrolls away. A much
  // denser later page can switch to windowing and change the row offsets.
  const plainHit = useRef<{ row: number; top: number } | null>(null);
  const { anchorSeq, anchorPart } = props;
  const partKind = anchorPart?.kind;
  const partIndex = anchorPart?.index;
  const [jump, setJump] = useState<{ row: number; passes: number; top: number | null } | null>(null);
  const latest = useRef({ plan, enabled, list });
  latest.current = { plan, enabled, list };
  useLayoutEffect(() => {
    plainHit.current = null;
    if (anchorSeq == null) return;
    const { plan: current, enabled: windowed, list: virtualList } = latest.current;
    const note = partKind === "note" && partIndex !== undefined ? current.marginalia[partIndex] : undefined;
    let row = note?.anchorIndex ?? 0;
    if (!note) {
      for (const block of current.blocks) {
        if (block.seq <= anchorSeq) row = block.index;
        else break;
      }
    }
    setCurrentBlock(row);
    if (windowed) virtualList.scrollToIndex(row);
    setJump({ row, passes: 0, top: null });
  }, [anchorSeq, partKind, partIndex]);

  useLayoutEffect(() => {
    if (!enabled || !plainHit.current) return;
    const { row } = plainHit.current;
    plainHit.current = null;
    latest.current.list.scrollToIndex(row);
    setJump({ row, passes: 0, top: null });
  }, [enabled]);

  const pinned = props.pinned === true;
  const togglePin = () => {
    if (!props.onTogglePin || pinning) return;
    setPinning(true);
    setPinNote(null);
    void Promise.resolve()
      .then(() => props.onTogglePin?.())
      .catch((error) => {
        const message = error instanceof Error ? error.message : String(error);
        setPinNote(`Pin failed: ${message}`);
      })
      .finally(() => setPinning(false));
  };

  const jumpToMatch = (index: number) => {
    const total = find.matches.length;
    if (total === 0) {
      setActive(-1);
      return;
    }
    const wrapped = ((index % total) + total) % total;
    setActive(wrapped);
    if (toolOnly) setNoteJump((count) => count + 1);
    else scrollToBlock(find.matches[wrapped].blockIndex);
  };

  const onQuery = (value: string) => {
    setQuery(value);
    const next = buildFind(plan, value, 0);
    setActive(next.matches.length > 0 ? 0 : -1);
    if (next.matches.length === 0) return;
    if (toolOnly) setNoteJump((count) => count + 1);
    else scrollToBlock(next.matches[0].blockIndex);
  };

  const normalized = { session, messages, toolCalls };
  const doExport = (format: ExportFormat) => {
    if (exportBusy.current) return;
    exportBusy.current = true;
    setExporting(true);
    setExportNote("Loading export...");
    void (async () => {
      try {
        if (!props.onExport) throw new Error("no saver is connected");
        const complete = props.exportSource ? await props.exportSource() : normalized;
        const stillShown = () => exportVisible.current.mounted && exportVisible.current.sessionId === complete.session.id;
        if (!stillShown()) {
          if (exportVisible.current.mounted) setExportNote("nothing exported yet");
          return;
        }
        const contents =
          format === "markdown"
            ? exportMarkdown(complete, { redact: redactExport })
            : await exportHtmlAsync(complete, { redact: redactExport, theme });
        if (!stillShown()) {
          if (exportVisible.current.mounted) setExportNote("nothing exported yet");
          return;
        }
        const name = exportFileName(complete.session, format);
        const answer = await props.onExport({ format, name, contents });
        if (!stillShown()) return;
        if (answer?.status === "cancelled") {
          setExportNote("nothing exported yet");
          return;
        }
        const written = answer?.name ?? name;
        setExportNote(`${written} written as ${format}, ${redactExport ? "redacted" : "unredacted"}`);
      } catch (error) {
        if (exportVisible.current.mounted) {
          const message = error instanceof Error ? error.message : String(error);
          setExportNote(`Export failed: ${message}`);
        }
      } finally {
        exportBusy.current = false;
        if (exportVisible.current.mounted) setExporting(false);
      }
    })();
  };

  const total = find.matches.length;
  const shown = active >= 0 && total > 0 ? active + 1 : 0;

  // Notes can hang far below their row. Keep the row of the note that was asked for, or the note goes with it.
  // The rows just before it stay too: their notes push it down, so it would move whenever they came or went.
  const noteRow = partKind === "note" && partIndex !== undefined ? plan.marginalia[partIndex]?.anchorIndex ?? null : null;
  const visible = enabled
    ? plan.blocks.filter(({ index }) =>
        (index >= list.first && index < list.last) || (noteRow !== null && index >= noteRow - overscan && index <= noteRow))
    : plan.blocks;

  // content, search, window, theme and the notes column switch all change what sits where
  useLayoutEffect(() => {
    relayout();
  }, [relayout, plan, find, visible.length, list.first, list.last, theme, marginalia, enabled, notesByAnchor]);

  useLayoutEffect(() => {
    // Scroll after an explicit jump, even when the active match did not change.
    if (noteJump) pageRef.current?.querySelector("[data-find-match='active']")?.scrollIntoView?.({ block: "nearest" });
  }, [noteJump]);

  // Mount the target window, then account for the actual heights measured by
  // its row refs. Near the end the browser stops short of the target, which mounts
  // more rows above it, so go on until neither the row nor the page moves.
  // Finish in synchronous layout passes, never on a later scroll.
  const renderedOffset = jump && list.offsetOf(jump.row);
  useLayoutEffect(() => {
    if (!jump) return;
    const { row, passes, top } = jump;
    const again = enabled && passes < MAX_JUMP_PASSES;
    if (again && list.offsetOf(row) !== renderedOffset) {
      list.scrollToIndex(row);
      setJump({ row, passes: passes + 1, top: null });
      return;
    }
    const node = pageRef.current?.querySelector(`#row-${row}`);
    if (!node) {
      setJump(null);
      return;
    }
    const target = partKind === "note" && partIndex !== undefined
      ? node.querySelector(`[data-note-id="${plan.marginalia[partIndex]?.id}"]`)
      : partKind === "body" && partIndex !== undefined
        ? node.querySelector("[data-folio-body]")?.children[partIndex]
        : null;
    (target ?? node).scrollIntoView?.({ block: "start" });
    const reached = list.readScroll();
    if (!enabled) plainHit.current = { row, top: reached };
    // Browsers round the position, so a step of one pixel is no move.
    const moved = top === null || Math.abs(reached - top) > 1;
    setJump(again && moved ? { row, passes: passes + 1, top: reached } : null);
  }, [jump, enabled, list, renderedOffset, partKind, partIndex, plan.marginalia]);

  const title = titleLabel(session);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const [clipped, setClipped] = useState(false);
  const [titleOpen, setTitleOpen] = useState(false);
  const pointerDown = useRef(false);
  const measureTitle = useCallback(() => {
    const heading = titleRef.current;
    // An open title shows every line, so measure again after it folds back up.
    if (!heading || heading.matches(":focus, .is-open")) return;
    // Chromium can count a few pixels of ink below the last line. Look for a missing line.
    const halfLine = parseFloat(getComputedStyle(heading).lineHeight) / 2 || 0;
    setClipped(heading.scrollHeight > heading.clientHeight + halfLine);
  }, []);
  useLayoutEffect(measureTitle, [measureTitle, title, titleOpen]);

  useEffect(() => {
    const track = (event: Event) => { pointerDown.current = event.type === "pointerdown"; };
    const kinds = ["pointerdown", "pointerup", "pointercancel"];
    for (const kind of kinds) document.addEventListener(kind, track, true);
    return () => { for (const kind of kinds) document.removeEventListener(kind, track, true); };
  }, []);

  const foldTitle = (force = false) => {
    const heading = titleRef.current;
    if (!heading || (!force && heading.matches(":focus"))) return;
    heading.scrollTop = 0;
    setTitleOpen(false);
  };
  // The press that takes the focus away must end on the button it began on,
  // so nothing below the title moves until the pointer is up and its click is out.
  const onTitleBlur = () => {
    if (!pointerDown.current) return foldTitle();
    const release = () => {
      document.removeEventListener("pointerup", release);
      document.removeEventListener("pointercancel", release);
      setTimeout(foldTitle);
    };
    document.addEventListener("pointerup", release);
    document.addEventListener("pointercancel", release);
  };

  useEffect(() => {
    if (!titleOpen) return;
    const close = (event: MouseEvent) => {
      const heading = titleRef.current;
      if (heading && event.target instanceof Node && !heading.contains(event.target)) foldTitle(true);
    };
    document.addEventListener("contextmenu", close, true);
    return () => document.removeEventListener("contextmenu", close, true);
  }, [titleOpen]);

  // container resize, the narrow breakpoint, and web fonts arriving change line breaks and so heights
  useEffect(() => {
    const onResize = () => {
      measureTitle();
      relayout();
    };
    window.addEventListener("resize", onResize);
    const page = pageRef.current;
    const watcher = typeof ResizeObserver === "undefined" || !page ? null : new ResizeObserver(onResize);
    if (watcher && titleRef.current) watcher.observe(titleRef.current);
    if (watcher && page) {
      watcher.observe(page);
      const scroller = page.closest(".folio-scroll");
      if (scroller) watcher.observe(scroller);
    }
    const query = typeof window.matchMedia === "function" ? window.matchMedia(NARROW_QUERY) : null;
    query?.addEventListener?.("change", onResize);
    let cancelled = false;
    void document.fonts?.ready?.then(() => {
      if (!cancelled) onResize();
    });
    return () => {
      cancelled = true;
      window.removeEventListener("resize", onResize);
      watcher?.disconnect();
      query?.removeEventListener?.("change", onResize);
    };
  }, [relayout, enabled, measureTitle]);

  return (
    <div
      className={`folio-shell${showContents ? "" : " folio-shell--no-rail"}`}
      data-theme={theme}
      data-folio="true"
    >
      {showContents && (
        <ContentsRail
          entries={plan.toc}
          currentBlock={currentBlock}
          onJump={(entry: TocEntry) => {
            setCurrentBlock(entry.blockIndex);
            scrollToBlock(entry.blockIndex);
          }}
        />
      )}

      <header className="folio-head">
        <div>
          <h1
            ref={titleRef}
            className={`folio-head__title${titleOpen ? " is-open" : ""}`}
            title={title}
            tabIndex={clipped ? 0 : undefined}
            onFocus={() => setTitleOpen(true)}
            onBlur={onTitleBlur}
          >
            {title}
          </h1>
          <p className="folio-head__meta">{`${modelLabel(session)}  \u00B7  ${session.turns} ${turnsWord(session.turns)}  \u00B7  ${plan.blocks.length} ${plan.blocks.length === 1 ? "block" : "blocks"}`}</p>
        </div>
        <FindBar
          query={query}
          shown={shown}
          total={total}
          onQuery={onQuery}
          onNext={() => jumpToMatch(active + 1)}
          onPrevious={() => jumpToMatch(active - 1)}
          onClear={() => onQuery("")}
        />
      </header>

      {((props.exportEnabled ?? true) || props.onTogglePin || props.actions) ? (
        <div className="folio-tools">
          <div className="folio-tools__groups">
            {(props.onTogglePin || props.actions) && (
              <div className="folio-actions" role="group" aria-label="Session">
                {props.onTogglePin && (
                  <button
                    type="button"
                    className="folio-button"
                    aria-label={pinned ? "Unpin session" : "Pin session"}
                    aria-pressed={pinned}
                    disabled={pinning}
                    onClick={togglePin}
                  >
                    <PinGlyph />
                    {pinned ? "Pinned" : "Pin"}
                  </button>
                )}
                {props.actions}
              </div>
            )}
            {(props.exportEnabled ?? true) && (
              <div className="folio-actions" role="group" aria-label="Export">
                <span className="folio-actions__label" aria-hidden="true">Export</span>
                <button type="button" className="folio-button" aria-label="Export Markdown" disabled={exporting} onClick={() => doExport("markdown")}>
                  <ExportGlyph />
                  Markdown
                </button>
                <button type="button" className="folio-button" aria-label="Export HTML" disabled={exporting} onClick={() => doExport("html")}>
                  <ExportGlyph />
                  HTML
                </button>
                <label className="folio-check" title="Masks the paths, emails, tokens and keys it recognises. Read the file before you share it.">
                  <input
                    type="checkbox"
                    className="folio-check__box"
                    checked={redactExport}
                    onChange={(event) => setRedactExport(event.target.checked)}
                  />
                  <span>Redact private details</span>
                </label>
              </div>
            )}
            <output className="folio-status" role="status" aria-label={pinNote ? "Pin" : "Export"}>
              {pinNote ?? ((props.exportEnabled ?? true) ? exportNote : "")}
            </output>
          </div>
        </div>
      ) : null}

      <div className="folio-sheet" key={session.id} data-folio-sheet="true">
      <div className="folio-roll" aria-hidden="true" />
      <div
        className="folio-scroll"
        ref={list.scrollRef}
        onScroll={(event) => {
          if (plainHit.current && event.currentTarget.scrollTop !== plainHit.current.top) plainHit.current = null;
        }}
        data-folio-scroll="true"
        data-total-blocks={plan.blocks.length}
        style={height ? { height } : undefined}
        tabIndex={0}
      >
        <div className="folio-viewport" style={enabled ? { height: list.totalHeight } : undefined}>
          <SidenoteLayoutContext.Provider value={relayout}>
          <article
            ref={pageRef}
            className="folio-page"
            data-surface="parchment"
            data-type-scale="folio"
            data-virtualized={enabled ? "true" : "false"}
            data-rendered-blocks={visible.length}
          >
            {toolOnly && plan.marginalia.length > 0 && (
              <div className="folio-row" id="row-0">
                <div className="folio-body" />
                <div className="folio-margin">
                  {plan.marginalia.map((note) => (
                    <Marginalia key={note.id} note={note} find={find} />
                  ))}
                </div>
              </div>
            )}
            {visible.map((block) => (
              <Row
                key={block.id}
                block={block}
                notes={marginalia ? (notesByAnchor.get(block.index) ?? []) : []}
                find={find}
                current={block.index === currentBlock}
                style={enabled ? { transform: `translateY(${list.offsetOf(block.index)}px)` } : undefined}
                rowRef={enabled ? list.measure(block.index) : undefined}
                sidenotes
              />
            ))}
          </article>
          </SidenoteLayoutContext.Provider>
        </div>
      </div>
      </div>

      <footer className="folio-foot" role="group" aria-label="Session details">
        <span className="folio-foot__model">{modelLabel(session)}</span>
        <span className="folio-foot__label" aria-hidden="true">Tokens</span>
        {session.tokens_in === null || session.tokens_out === null ? (
          <span className="folio-foot__item folio-foot__count">{tokensLabel(session)}</span>
        ) : (
          <span className="folio-foot__item folio-foot__count">
            <span className="folio-foot__figure">{session.tokens_in.toLocaleString("en-US")}</span> in /{" "}
            <span className="folio-foot__figure">{session.tokens_out.toLocaleString("en-US")}</span> out
          </span>
        )}
        <span className="folio-foot__item">
          <span className="folio-foot__figure">{session.turns}</span> {turnsWord(session.turns)}
        </span>
        <span className="folio-foot__item">{agentLabel(session.agent_id)}</span>
        <span className="folio-foot__item">{formatDuration(session.started_at, session.ended_at, session.status)}</span>
      </footer>
    </div>
  );
}
