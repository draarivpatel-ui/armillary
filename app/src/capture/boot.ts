/**
 * Entry for the capture runner. Imported dynamically from main.tsx only in a frontend build made
 * with VITE_ARMILLARY_CAPTURE=1 (tools/capture-app/run.sh), and only acts when the Rust core
 * (built with --features capture) answers capture_config with a tour. A normal build contains
 * none of this code.
 */
import { invoke } from "@tauri-apps/api/core";
import { sessionRemove, sessionsQuery } from "../api/archive";
import { runTour, type TourHost } from "./runner";
import { removeProbe, webglProbe } from "./probes";
import { validateTour, type Tour } from "./tour";

const tauriHost: TourHost = {
  snapshot: (name) =>
    invoke<string>("capture_snapshot", { name, viewport: { width: window.innerWidth, height: window.innerHeight } }),
  resize: (width, height) => invoke("capture_resize", { width, height }),
  quit: (code) => invoke("capture_quit", { code }),
  report: async (json) => {
    await invoke("capture_report", { json });
  },
};

type CaptureProofWindow = Window & {
  __armillaryLocators?: Record<string, ((id: string) => DOMRect | null) | undefined>;
  __armillaryRemovedLiveId?: string;
};

function captureProofWindow(): CaptureProofWindow {
  return window as CaptureProofWindow;
}

/** Remove the synthetic working Aurora chat after its import, for the removal proof tour. */
async function removeLiveAurora(): Promise<void> {
  for (let attempt = 0; attempt < 300; attempt += 1) {
    const page = await sessionsQuery({ limit: 200 }).catch(() => null);
    const row = page?.items.find((s) =>
      (s.project_root ?? "").endsWith("/aurora-docs") && (s.display_title ?? "").includes("Add dark mode tokens"));
    if (row) {
      await sessionRemove(row.id);
      captureProofWindow().__armillaryRemovedLiveId = row.id;
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error("the synthetic Aurora live chat did not reach the archive");
}

/** Click the planet whose archive row was just removed, using the Orrery's capture locator. */
function clickRemovedLive(): void {
  const w = captureProofWindow();
  const id = w.__armillaryRemovedLiveId;
  const rect = id ? w.__armillaryLocators?.planet?.(id) : null;
  const canvas = document.querySelector("canvas");
  if (!id || !rect || !canvas) throw new Error("the removed live planet is not on the Orrery");
  canvas.dispatchEvent(new MouseEvent("click", {
    bubbles: true,
    cancelable: true,
    clientX: rect.left + rect.width / 2 - window.scrollX,
    clientY: rect.top + rect.height / 2 - window.scrollY,
  }));
}

export async function startCapture(): Promise<void> {
  const raw = await invoke<string | null>("capture_config").catch(() => null);
  if (!raw) return;
  let tour: Tour;
  try {
    tour = JSON.parse(raw) as Tour;
  } catch (e) {
    await tauriHost.report?.(JSON.stringify({ ok: false, error: `tour is not valid JSON: ${String(e)}` }));
    await tauriHost.quit?.(2);
    return;
  }
  const problems = validateTour(tour);
  if (problems.length > 0) {
    await tauriHost.report?.(JSON.stringify({ ok: false, error: "invalid tour", problems }, null, 2));
    await tauriHost.quit?.(2);
    return;
  }
  (window as unknown as Record<string, unknown>).__armillaryCapture = {
    webglProbe,
    removeProbe,
    removeLiveAurora,
    clickRemovedLive,
  };
  await runTour(tour, tauriHost);
}
