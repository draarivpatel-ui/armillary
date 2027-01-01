// The first answer of the live model must say whether a real scan has finished yet,
// so the Orrery never claims "No agent is running" before the first look.
import { describe, it, expect, vi, beforeEach } from "vitest";
import { watchLiveModel, resetLiveCaches, type LiveListResult } from "./live";

const { mockCall, mockSubscribe, core } = vi.hoisted(() => ({
  mockCall: vi.fn(),
  mockSubscribe: vi.fn(),
  core: { value: true },
}));

vi.mock("./client", () => ({
  call: (...args: unknown[]) => mockCall(...args),
  subscribe: (...args: unknown[]) => mockSubscribe(...args),
  isCoreAvailable: () => core.value,
}));

function answerScanReady(ready: boolean) {
  mockCall.mockImplementation(async (cmd: string) => {
    if (cmd === "live_scan_ready") return ready;
    if (cmd === "live_list") return [];
    if (cmd === "agents_list") return [];
    return null;
  });
}

async function settle() {
  await new Promise((resolve) => setTimeout(resolve, 10));
}

describe("watchLiveModel scan completeness", () => {
  beforeEach(() => {
    mockCall.mockReset();
    mockSubscribe.mockReset();
    resetLiveCaches();
    core.value = true;
    mockSubscribe.mockResolvedValue(() => {});
  });

  it("is not complete while the first scan has not finished", async () => {
    answerScanReady(false);
    const models: LiveListResult[] = [];
    await watchLiveModel((m) => models.push(m), () => {});
    await settle();
    expect(models.length).toBeGreaterThan(0);
    expect(models[0].scanComplete).toBe(false);
  });

  it("asks once more when the first readiness question fails", async () => {
    let readinessCalls = 0;
    mockCall.mockImplementation(async (cmd: string) => {
      if (cmd === "live_scan_ready") {
        readinessCalls += 1;
        if (readinessCalls === 1) throw new Error("core busy");
        return true;
      }
      if (cmd === "live_list") return [];
      if (cmd === "agents_list") return [];
      return null;
    });
    const models: LiveListResult[] = [];
    await watchLiveModel((m) => models.push(m), () => {});
    await settle();
    expect(models.length).toBeGreaterThan(0);
    expect(models[0].scanComplete).toBe(true);
    expect(readinessCalls).toBe(2);
  });

  it("stays incomplete when the readiness question fails twice", async () => {
    mockCall.mockImplementation(async (cmd: string) => {
      if (cmd === "live_scan_ready") throw new Error("core busy");
      if (cmd === "live_list") return [];
      if (cmd === "agents_list") return [];
      return null;
    });
    const models: LiveListResult[] = [];
    await watchLiveModel((m) => models.push(m), () => {});
    await settle();
    expect(models.length).toBeGreaterThan(0);
    expect(models[0].scanComplete).toBe(false);
  });

  it("is complete when the scan already ran before the view opened", async () => {
    answerScanReady(true);
    const models: LiveListResult[] = [];
    await watchLiveModel((m) => models.push(m), () => {});
    await settle();
    expect(models.length).toBeGreaterThan(0);
    expect(models[0].scanComplete).toBe(true);
  });

  it("becomes complete when the first live update arrives", async () => {
    answerScanReady(false);
    let handler: ((lives: never[]) => void) | null = null;
    mockSubscribe.mockImplementation(async (_event: string, cb: (lives: never[]) => void) => {
      handler = cb;
      return () => {};
    });
    const models: LiveListResult[] = [];
    await watchLiveModel((m) => models.push(m), () => {});
    await settle();
    expect(models[0].scanComplete).toBe(false);
    handler!([]);
    await settle();
    expect(models[models.length - 1].scanComplete).toBe(true);
  });
});
