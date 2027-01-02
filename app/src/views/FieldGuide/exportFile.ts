import { useSyncExternalStore } from "react";
import { cancelExportFileImport, importExportFile, onExportImportProgress, type ExportImportResult } from "../../api/archive";

// The native job outlives this view when the reader switches to Search and back.
type State = { phase: "idle" | "choosing" | "reading" | "stopping"; note: string };
let state: State = { phase: "idle", note: "" };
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
  const parts = [
    r.added && `${r.added} new`,
    r.existing && `${r.existing} already there`,
    r.grown && `${r.grown} extended`,
    r.changed && `${r.changed} changed (first copy kept)`,
    r.removed && `${r.removed} kept removed`,
    r.tooLarge && `${r.tooLarge} too large`,
    r.damaged && `${r.damaged} could not be read`,
    r.otherAnswers && `${r.otherAnswers} other ${r.otherAnswers === 1 ? "answer" : "answers"} left out`,
  ].filter(Boolean);
  return parts.length ? `${parts.join(", ")}.` : "No visible messages to import.";
}

export function useExportFile() {
  return useSyncExternalStore(subscribe, () => state);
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
  update("choosing", "Choose a ChatGPT or Claude JSON or ZIP file.");
  let off: (() => void) | undefined;
  try {
    off = await onExportImportProgress((count) => {
      if (state.phase === "choosing" || state.phase === "reading") {
        update("reading", count ? `${count.toLocaleString()} conversations read.` : "Reading conversations...");
      }
    });
    const result = await importExportFile();
    update("idle", result ? resultLine(result) : "No file chosen.");
  } catch (error) {
    update("idle", error instanceof Error ? error.message : "The import stopped.");
  } finally {
    off?.();
  }
}
