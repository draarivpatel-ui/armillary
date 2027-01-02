import { useSyncExternalStore } from "react";
import { cancelExportFileImport, importExportFile, onExportImportProgress, type ExportImportResult } from "../../api/archive";

// The native job outlives this view when the reader switches to Search and back.
type State = { phase: "idle" | "choosing" | "reading" | "stopping"; note: string };
let state: State = { phase: "idle", note: "" };
// Goes up when the archive is deleted, so an import that was still ending cannot report into the new one.
let archiveRun = 0;
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function update(phase: State["phase"], note: string): State {
  state = { phase, note };
  listeners.forEach((notify) => notify());
  return state;
}

function resultLine(r: ExportImportResult) {
  const chats = (count: number, adjective = "") =>
    `${count.toLocaleString()} ${adjective}${count === 1 ? "chat" : "chats"}`;
  const parts = [
    r.added && chats(r.added, "new "),
    r.existing && `${chats(r.existing)} already there`,
    r.grown && `${chats(r.grown)} got new messages`,
    r.changed && `${chats(r.changed, "changed ")} (${r.changed === 1 ? "first copy" : "first copies"} kept)`,
    r.removed && `${chats(r.removed, "removed ")} left out`,
    r.tooLarge && `${chats(r.tooLarge)} too large`,
    r.damaged && `${chats(r.damaged)} could not be read`,
    r.otherAnswers && `${r.otherAnswers.toLocaleString()} other ${r.otherAnswers === 1 ? "answer" : "answers"} left out`,
  ].filter(Boolean);
  return parts.length ? `${parts.join(", ")}.` : "No visible messages to import.";
}

export function useExportFile() {
  return useSyncExternalStore(subscribe, () => state);
}

/** The archive was deleted: what an earlier import said about it no longer holds. */
export function forgetExportFile() {
  archiveRun += 1;
  update("idle", "");
}

export async function chooseOrCancel() {
  if (state.phase === "reading") {
    const stopping = update("stopping", "Stopping after this conversation.");
    try {
      await cancelExportFileImport();
    } catch {
      if (state === stopping) update("reading", "Could not stop the import. Try again.");
    }
    return;
  }
  if (state.phase !== "idle") return;
  const run = archiveRun;
  const finish = (note: string) => { if (run === archiveRun) update("idle", note); };
  update("choosing", "Choose a ChatGPT or Claude JSON or ZIP file.");
  let off: (() => void) | undefined;
  try {
    off = await onExportImportProgress((count) => {
      if (run !== archiveRun) return;
      if (state.phase === "choosing" || state.phase === "reading") {
        update("reading", count ? `${count.toLocaleString()} conversations read.` : "Reading conversations...");
      }
    });
    const result = await importExportFile();
    finish(result ? resultLine(result) : "No file chosen.");
  } catch (error) {
    finish(error instanceof Error ? error.message : "The import stopped.");
  } finally {
    off?.();
  }
}
