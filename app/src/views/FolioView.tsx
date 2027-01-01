import React, { useEffect, useMemo, useRef, useState } from "react";
import { ArmillaryMark, Mark } from "@orrery/design";
import "./folio-view.css";
import { Folio, anchorSeqFor, fromContract } from "@orrery/folio";
import type { Message, Session } from "@armillary/model";
import { loadSessionMessages, saveSessionExport, sessionGet, sessionPinSet, sessionRemove, sessionsQuery, type SessionRow } from "../api/archive";
import { dataMode } from "../api/client";
import { useNavigation } from "../navigation";
import { RemoveSessionDialog } from "./RemoveSessionDialog";

type Load =
  | { status: "loading" }
  | { status: "empty" }
  | { status: "missing" }
  | { status: "removed"; asideCopies: number }
  | { status: "error"; message: string }
  | { status: "ready"; session: SessionRow; messages: Message[]; total: number; finished: boolean };

function useDocumentTheme(): "dark" | "light" {
  const read = () =>
    typeof document !== "undefined" && document.documentElement.getAttribute("data-theme") === "light"
      ? "light"
      : "dark";
  const [theme, setTheme] = useState<"dark" | "light">(read);
  useEffect(() => {
    if (typeof MutationObserver === "undefined") return;
    const observer = new MutationObserver(() => setTheme(read()));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, []);
  return theme;
}

/**
 * The Folio inside the app: the real ui/folio reader fed by session_get and messages_page (page by page,
 * first page rendered at once) through the contract adapter. Opens the session the navigation asks for,
 * at its anchor; with no target it opens the most recent session.
 */
export const FolioView: React.FC = () => {
  const { folioTarget } = useNavigation();
  const theme = useDocumentTheme();
  const [load, setLoad] = useState<Load>({ status: "loading" });
  const [pinUpdates, setPinUpdates] = useState<Record<string, boolean>>({});
  const [confirmRemove, setConfirmRemove] = useState(false);
  const removeTrigger = useRef<HTMLButtonElement | null>(null);
  const loadVersion = useRef(0);
  const mode = dataMode();

  useEffect(() => {
    let active = true;
    const version = ++loadVersion.current;
    const current = () => active && loadVersion.current === version;
    setLoad({ status: "loading" });
    setConfirmRemove(false);
    (async () => {
      let session: SessionRow | null = null;
      if (folioTarget) {
        session = await sessionGet(folioTarget.sessionId);
      } else {
        session = (await sessionsQuery({ limit: 1 })).items[0] ?? null;
      }
      if (!current()) return;
      if (!session) {
        setLoad({ status: folioTarget ? "missing" : "empty" });
        return;
      }
      const opened = session;
      const anchor = folioTarget?.anchor;
      let shown = 0;
      let anchorShown = !anchor;
      const result = await loadSessionMessages(opened.id, {
        // Every page shown builds the whole reader anew. Show the first page, the one with the anchor, and
        // then only twice as much each time, so a long session costs a few builds and not one per page.
        onPage: (soFar, total) => {
          const hasAnchor = !anchorShown && soFar.slice(shown).some((m) =>
            typeof anchor?.seq === "number" ? m.seq >= anchor.seq : m.id === anchor?.message_id);
          if (shown > 0 && soFar.length < Math.min(shown * 2, total) && !hasAnchor) return;
          shown = soFar.length;
          if (hasAnchor) anchorShown = true;
          if (current()) setLoad({ status: "ready", session: opened, messages: soFar, total, finished: soFar.length >= total });
        },
      });
      if (current()) {
        setLoad({ status: "ready", session: opened, messages: result.messages, total: result.total, finished: true });
      }
    })().catch((err: unknown) => {
      if (!current()) return;
      if ((err as { code?: unknown })?.code === "session_removed") {
        setLoad({ status: "removed", asideCopies: 0 });
        return;
      }
      setLoad({ status: "error", message: err instanceof Error ? err.message : String(err) });
    });
    return () => {
      active = false;
    };
  }, [folioTarget]);

  const anchorSeq = useMemo(() => {
    if (load.status !== "ready" || !folioTarget?.anchor) return null;
    const { seq, message_id } = folioTarget.anchor;
    if (typeof seq === "number") return seq;
    return message_id ? anchorSeqFor(load.messages, message_id) : null;
  }, [load, folioTarget]);

  const blockIndex = folioTarget?.anchor?.block_index;
  const folio = useMemo(
    () => {
      if (load.status !== "ready") return null;
      const anchor = anchorSeq !== null && blockIndex !== undefined ? { seq: anchorSeq, block_index: blockIndex } : undefined;
      const out = fromContract(load.session, load.messages, anchor);
      // show the derived title when the agent recorded none (the contract title stays unknown)
      const display = (load.session as Session & { display_title?: string | null }).display_title;
      if (!out.session.title && display) out.session.title = display;
      return out;
    },
    [load, anchorSeq, blockIndex],
  );

  // With an anchor, wait until its message has arrived so the reader opens exactly there.
  const partial = load.status === "ready" && load.finished && load.messages.length < load.total;
  const missingAnchor = partial && folioTarget?.anchor != null &&
    (anchorSeq === null || !load.messages.some((m) => m.seq === anchorSeq));
  const showFolio = load.status === "ready" &&
    (anchorSeq === null || load.finished || load.messages.some((m) => m.seq >= anchorSeq));

  // A message that holds only tool calls makes no block, so judge the whole session by the pages at hand.
  const expectedBlocks = load.status === "ready" && folio && load.messages.length > 0
    ? Math.round((folio.messages.length * load.total) / load.messages.length)
    : undefined;

  return (
    <section className="folio-view" aria-label="Folio" data-data-mode={mode} data-folio-state={load.status}>
      {mode === "mock" && (
        <Mark tone="neutral" shape="ring" className="folio-view__mode" title="No archive is connected in this window; this session is an example">
          Demo data
        </Mark>
      )}
      {load.status === "loading" && <FolioNote title="Opening the folio" />}
      {load.status === "empty" && (
        <FolioNote
          title="No sessions in the archive yet."
          body="Import from the Field Guide, then open one from the Almanac or Search."
        />
      )}
      {load.status === "missing" && (
        <FolioNote
          title="This session is not in the archive yet."
          body="It appears here once its agent's history has been imported."
        />
      )}
      {load.status === "removed" && (
        <FolioNote
          title="This session was removed from the archive."
          body={load.asideCopies > 0
            ? "An older copy of the archive that was moved aside may still have this session, and Delete archive and reset removes those copies, too."
            : undefined}
        />
      )}
      {load.status === "error" && <FolioNote title="This session could not be opened." body={load.message} alert />}
      {load.status === "ready" && folio && showFolio && (
        <Folio
          key={`${load.session.id}:${folioTarget?.nonce ?? 0}`}
          session={folio.session}
          messages={folio.messages}
          toolCalls={folio.toolCalls}
          theme={theme}
          anchorSeq={missingAnchor ? null : anchorSeq}
          anchorPart={folio.anchorPart}
          expectedBlocks={anchorSeq == null ? undefined : expectedBlocks}
          pinned={pinUpdates[load.session.id] ?? load.session.pinned}
          onTogglePin={async () => {
            if (load.status !== "ready") return;
            const current = pinUpdates[load.session.id] ?? load.session.pinned;
            const next = !current;
            await sessionPinSet(load.session.id, next);
            setPinUpdates((pins) => ({ ...pins, [load.session.id]: next }));
          }}
          exportSource={async () => {
            if (load.status !== "ready") throw new Error("session is not open");
            const complete = await loadSessionMessages(load.session.id, { max: Number.MAX_SAFE_INTEGER });
            const out = fromContract(load.session, complete.messages);
            const display = (load.session as Session & { display_title?: string | null }).display_title;
            if (!out.session.title && display) out.session.title = display;
            return { session: out.session, messages: out.messages, toolCalls: out.toolCalls };
          }}
          onExport={(result) =>
            saveSessionExport({
              defaultName: result.name,
              format: result.format,
              contents: result.contents,
            })
          }
          actions={mode === "core" ? (
            <button
              ref={removeTrigger}
              type="button"
              className="folio-button"
              aria-label="Remove from archive"
              onClick={() => setConfirmRemove(true)}
            >
              Remove from archive
            </button>
          ) : undefined}
        />
      )}
      {confirmRemove && load.status === "ready" && (
        <RemoveSessionDialog
          trigger={removeTrigger}
          onCancel={() => setConfirmRemove(false)}
          onConfirm={async () => {
            const removal = await sessionRemove(load.session.id);
            loadVersion.current += 1;
            setConfirmRemove(false);
            setLoad({ status: "removed", asideCopies: removal.aside_copies });
          }}
        />
      )}
      {load.status === "ready" && partial && (
        <p role="status">
          {`Showing only the first ${load.messages.length} of ${load.total} messages.`}
          {missingAnchor && " The requested message is not shown."}
        </p>
      )}
      {load.status === "ready" && !load.finished && (
        <p className="folio-view__progress" aria-live="polite">
          {`Loaded ${load.messages.length} of ${load.total} messages`}
        </p>
      )}
    </section>
  );
};

/** An engraved note in the middle of the stage: loading, empty, missing or failed. */
function FolioNote({ title, body, alert = false }: { title: string; body?: string; alert?: boolean }) {
  return (
    <div className="folio-view__note" role={alert ? "alert" : "status"}>
      <ArmillaryMark size={48} className="folio-view__note-mark" />
      <p className="folio-view__note-title">{title}</p>
      {body && <p className="folio-view__note-body">{body}</p>}
    </div>
  );
}

export default FolioView;
