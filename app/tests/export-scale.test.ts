import { describe, expect, it, afterEach } from "vitest";
import { loadSessionMessages, resetArchiveClient, setArchiveClient, type ArchiveClient } from "../src/api/archive";
import type { Message, Page } from "../src/api/types";

function scaleMessage(seq: number): Message {
  return {
    id: `scale-${seq}`,
    session_id: "scale-session",
    seq,
    role: seq % 2 ? "user" : "assistant",
    blocks: [{ type: "text", text: `scale message ${seq}: a short but realistic line of transcript text.` }],
    at: null,
  };
}

function memoryRss(): number {
  return process.memoryUsage().rss;
}

function collectGarbage() {
  (globalThis as { gc?: () => void }).gc?.();
}

async function measure<T>(make: () => Promise<T>): Promise<{ ms: number; rssBefore: number; rssAfter: number; value: T }> {
  collectGarbage();
  const rssBefore = memoryRss();
  const started = performance.now();
  const value = await make();
  const ms = performance.now() - started;
  const rssAfter = memoryRss();
  return { ms, rssBefore, rssAfter, value };
}

const scaleIt = process.env.EXPORT_SCALE === "1" ? it : it.skip;

describe("export loading scale measurement", () => {
  afterEach(() => resetArchiveClient());

  scaleIt("measures loading 60,000 messages through the page loop", async () => {
    const client: ArchiveClient = {
      sessions_query: async () => ({ items: [], total: 0, limit: 50, offset: 0 }),
      usage_report: async () => ({ rows: [], input_tokens: null, output_tokens: null, sessions_with_usage: 0, sessions_total: 0, sessions_without_usage: 0 }),
      projects_list: async () => [],
      search: async () => ({ items: [], limit: 50, offset: 0, has_more: false }),
      session_get: async () => null,
      session_pin_set: async () => {},
      messages_page: async (_id: string, limit = 200, offset = 0): Promise<Page<Message>> => {
        const items = Array.from({ length: Math.max(0, Math.min(limit, 60_000 - offset)) }, (_, index) => scaleMessage(offset + index + 1));
        return { items, total: 60_000, limit, offset };
      },
    };
    setArchiveClient(client);
    const loaded = await measure(() => loadSessionMessages("scale-session", { max: Number.MAX_SAFE_INTEGER }));
    expect(loaded.value.messages).toHaveLength(60_000);
    expect(loaded.value.truncated).toBe(false);
    expect(loaded.value.messages[59_999].seq).toBe(60_000);
    console.log(`EXPORT_LOAD_MEASUREMENT ${JSON.stringify({
      messages: 60_000,
      ms: Math.round(loaded.ms),
      rssBeforeMB: Math.round(loaded.rssBefore / 1024 / 1024),
      rssAfterMB: Math.round(loaded.rssAfter / 1024 / 1024),
    })}`);
  }, 60_000);
});
