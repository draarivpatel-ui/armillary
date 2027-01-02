// The first answer of the live model must say whether a real scan has finished yet,
// so the Orrery never claims "No agent is running" before the first look.
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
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

describe("watchLiveModel while the archive is busy", () => {
  const live = (id: string, state: string) => ({ session_id: id, state, since: 1, observed_at: 1, evidence: [], confidence: "high", process: null, expires_at: null });
  const row = (id: string) => ({ id, agent_id: "claude-code", title: `Title of ${id}`, project_root: "/p" });
  let update: (lives: unknown[]) => void;
  let imported: (ids: string[]) => void;
  let held: Map<string, (row: unknown) => void>;
  let failedLookups: Map<string, unknown>;
  let models: LiveListResult[];
  let off: () => void;
  const removed = (id: string) => ({ ...live(id, "waiting"), evidence: [{ kind: "removed_from_archive" }] });
  const titles = () => models[models.length - 1]?.sessions.map((s) => s.title);
  const answer = async (id: string, value: unknown = row(id)) => {
    held.get(id)!(value);
    await vi.advanceTimersByTimeAsync(1);
  };
  const shown = () => models[models.length - 1]?.sessions.map((s) => [s.id, s.state, s.archived]);

  beforeEach(async () => {
    vi.useFakeTimers();
    mockCall.mockReset();
    mockSubscribe.mockReset();
    resetLiveCaches();
    core.value = true;
    held = new Map();
    failedLookups = new Map();
    models = [];
    mockSubscribe.mockImplementation(async (event: string, cb: (lives: unknown[]) => void) => {
      if (event === "live:archive") imported = cb;
      else update = cb;
      return () => {};
    });
    mockCall.mockImplementation((cmd: string, args?: { id?: string }) => {
      if (cmd === "live_scan_ready") return Promise.resolve(true);
      if (cmd === "session_get") {
        const id = args?.id ?? "";
        if (failedLookups.has(id)) return Promise.reject(failedLookups.get(id));
        return new Promise((resolve) => held.set(id, resolve));
      }
      return Promise.resolve([]);
    });
    off = await watchLiveModel((m) => models.push(m), () => {});
    await vi.advanceTimersByTimeAsync(1);
  });
  afterEach(() => vi.useRealTimers());

  it("joins a burst four at a time and only looks up changed files again", async () => {
    const burst = Array.from({ length: 200 }, (_, i) => ({ ...live(`chat-${i}`, "done"), expires_at: 900001 }));
    let active = 0;
    let peak = 0;
    const requests: string[] = [];
    mockCall.mockImplementation(async (cmd: string, args: { id: string }) => {
      if (cmd !== "session_get") return [];
      requests.push(args.id);
      peak = Math.max(peak, ++active);
      await Promise.resolve();
      active -= 1;
      return row(args.id);
    });
    update(burst);
    await vi.advanceTimersByTimeAsync(1);
    expect(titles()).toEqual(burst.map((s) => `Title of ${s.session_id}`));
    update(burst.map((s) => ({ ...s, observed_at: 2 })));
    await vi.advanceTimersByTimeAsync(1);
    expect([peak, requests.length]).toEqual([4, 200]);
    update([{ ...burst[0], expires_at: 900003 }, ...burst.slice(1)]);
    await vi.advanceTimersByTimeAsync(1);
    expect(requests.slice(200)).toEqual(["chat-0"]);
  });

  it("gets the waiting chat's first title while four earlier chats keep changing", async () => {
    const busy = ["a", "b", "c", "d"];
    const waiting = { ...live("last", "waiting"), expires_at: 900001 };
    let active = 0;
    let peak = 0;
    mockCall.mockImplementation(async (cmd: string, args: { id: string }) => {
      if (cmd !== "session_get") return [];
      peak = Math.max(peak, ++active);
      await new Promise((resolve) => setTimeout(resolve, 2100));
      active -= 1;
      return row(args.id);
    });
    for (let i = 0; i < 5; i++) {
      if (i) imported(busy);
      await vi.advanceTimersByTimeAsync(10);
      update([...busy.map((id) => ({ ...live(id, "working"), expires_at: 950000 + i * 2010 })), waiting]);
      await vi.advanceTimersByTimeAsync(2000);
    }
    expect(peak).toBe(4);
    expect(titles().at(-1)).toBe("Title of last");
    off();
  });

  it("catches up when an import finishes after the file stopped changing", async () => {
    const list = ["late", "early"].map((id) => ({ ...live(id, "done"), expires_at: 900001 }));
    update(list);
    await vi.advanceTimersByTimeAsync(1);
    await answer("early");
    await answer("late", null);
    expect(titles()).toEqual(["Untitled session", "Title of early"]);
    held.clear();
    update(list);
    await vi.advanceTimersByTimeAsync(1);
    expect(held.size).toBe(0);
    imported(["late"]);
    await vi.advanceTimersByTimeAsync(1);
    expect([...held.keys()]).toEqual(["late"]);
    await answer("late");
    expect(titles()).toEqual(["Title of late", "Title of early"]);
    imported(["early"]);
    await vi.advanceTimersByTimeAsync(1);
    await answer("early", { ...row("early"), turns: 9 });
    expect(models.at(-1)?.sessions[1].turns).toBe(9);
  });

  it("retries a missing title on that chat's next state change without polling the others", async () => {
    const list = Array.from({ length: 300 }, (_, i) => ({ ...live(`chat-${i}`, "working"), expires_at: 900001 }));
    for (const chat of list) failedLookups.set(chat.session_id, { code: "not_found" });
    const requests = () => mockCall.mock.calls.filter(([cmd]) => cmd === "session_get").length;
    update(list);
    await vi.advanceTimersByTimeAsync(1);
    expect(requests()).toBe(300);
    // A second app imported this chat. Local replay of the same file sends no notice.
    failedLookups.delete("chat-0");
    update(list.map((chat) => ({ ...chat, observed_at: 2 })));
    await vi.advanceTimersByTimeAsync(1);
    expect(requests()).toBe(300);
    update([{ ...list[0], state: "idle" }, ...list.slice(1)]);
    await vi.advanceTimersByTimeAsync(1);
    expect(requests()).toBe(301);
    await answer("chat-0", { ...row("chat-0"), turns: 1 });
    expect(models.at(-1)?.sessions[0]).toMatchObject({ title: "Title of chat-0", turns: 1, archived: true });
    update([{ ...list[0], state: "waiting" }, ...list.slice(1)]);
    await vi.advanceTimersByTimeAsync(1);
    expect(requests()).toBe(301);
  });

  it("does not cache a late answer across an import or a removal", async () => {
    const chat = { ...live("one", "done"), expires_at: 900001 };
    update([chat]);
    await vi.advanceTimersByTimeAsync(1);
    imported(["one"]);
    const old = held.get("one");
    await answer("one");
    expect(held.get("one")).not.toBe(old);
    update([removed("one")]);
    await answer("one");
    expect(titles()).toEqual(["Removed chat"]);
    held.clear();
    update([chat]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Untitled session"]);
    await answer("one");
    expect(titles()).toEqual(["Title of one"]);
  });

  it("retires queued lookups when the view closes", async () => {
    update(Array.from({ length: 200 }, (_, i) => live(String(i), "done")));
    await vi.advanceTimersByTimeAsync(1);
    expect(held.size).toBe(4);
    off();
    for (const [id, resolve] of held) resolve(row(id));
    await vi.advanceTimersByTimeAsync(1);
    expect(held.size).toBe(4);
  });

  it("shows that a chat needs you before its title is there", async () => {
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(shown()).toEqual([["one", "waiting", false]]);
    const before = models.length;
    held.get("one")!(row("one"));
    await vi.advanceTimersByTimeAsync(1);
    expect(shown()).toEqual([["one", "waiting", true]]);
    expect(models.length).toBe(before + 1);
    // The next list has the title at once, also while the archive is busy again.
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(shown()).toEqual([["one", "working", true]]);
  });

  it("shows a list once when the archive answers soon, and never an older list", async () => {
    const before = models.length;
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(100);
    update([live("two", "working")]);
    await vi.advanceTimersByTimeAsync(50);
    await answer("one");
    expect(models.length).toBe(before);
    await answer("two");
    await vi.advanceTimersByTimeAsync(500);
    expect(models.length).toBe(before + 1);
    expect(shown()).toEqual([["two", "working", true]]);
  });

  it("looks titles up for one list at a time, and then for the newest", async () => {
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(1);
    update([live("two", "working")]);
    update([live("three", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect([...held.keys()]).toEqual(["one"]);
    expect(shown()).toEqual([["three", "working", false]]);
    await answer("one");
    expect([...held.keys()]).toEqual(["one", "three"]);
    await answer("three");
    expect(titles()).toEqual(["Title of three"]);
  });

  it("keeps titles from a slow older lookup when no later list removed the chat", async () => {
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(1);
    update([live("one", "working")]);
    await answer("one");
    update([live("one", "idle")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Title of one"]);
  });

  it("never brings back a removed title from an older lookup", async () => {
    update([live("one", "idle")]);
    await vi.advanceTimersByTimeAsync(1);
    await answer("one");
    expect(titles()).toEqual(["Title of one"]);
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(1);
    update([removed("one")]);
    await answer("one");
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Untitled session"]);
  });

  it("forgets the title of a removed chat at once", async () => {
    update([live("gone", "idle"), live("kept", "idle")]);
    await vi.advanceTimersByTimeAsync(1);
    held.get("gone")!(row("gone"));
    await answer("kept");
    expect(titles()).toEqual(["Title of gone", "Title of kept"]);
    update([removed("gone"), live("kept", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Removed chat", "Title of kept"]);
    // The mark can come late for the next list. The title is not shown again for it.
    update([live("gone", "working"), live("kept", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Untitled session", "Title of kept"]);
  });

  it("keeps no title for the next view after it is closed", async () => {
    update([live("one", "idle")]);
    await vi.advanceTimersByTimeAsync(1);
    await answer("one");
    expect(titles()).toEqual(["Title of one"]);
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(1);
    off();
    const before = models.length;
    await answer("one");
    await vi.advanceTimersByTimeAsync(300);
    expect(models.length, "a closed view is not told anything").toBe(before);
    await watchLiveModel((m) => models.push(m), () => {});
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Untitled session"]);
  });
  it("forgets archive fields when the lookup says session_removed, and learns them again later", async () => {
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(1);
    await answer("one");
    expect(shown()).toEqual([["one", "working", true]]);

    failedLookups.set("one", { code: "archive_busy", message: "busy" });
    update([live("one", "idle")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(shown()).toEqual([["one", "idle", true]]);

    update([]);
    await vi.advanceTimersByTimeAsync(1);
    failedLookups.set("one", { code: "session_removed", message: "removed" });
    update([live("one", "waiting")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(shown()).toEqual([["one", "waiting", false]]);
    const returned = models[models.length - 1].sessions[0];
    expect([returned.title, returned.project_root, returned.turns]).toEqual(["Untitled session", "", 0]);

    update([removed("one")]);
    await vi.advanceTimersByTimeAsync(300);
    expect(titles()).toEqual(["Removed chat"]);

    failedLookups.delete("one");
    update([live("one", "working")]);
    await vi.advanceTimersByTimeAsync(1);
    await answer("one");
    await vi.advanceTimersByTimeAsync(300);
    expect(shown()).toEqual([["one", "working", true]]);
    expect(titles()).toEqual(["Title of one"]);
  });

});
